# Untangling Weave from PySide6: the Rust plan

> **Continues in the plugin architecture manifest.** As of 2026-10-18 the remaining steps run as phases of the [Weave plugin architecture manifest](https://claude.ai/code/artifact/7c7898e5-b944-493f-87fc-458a3207c082): R5e is P0, R8 is C1, R9 is C2, R6 and the schema half of R7 are P1, and the non-Qt renderer of R7 plus R10 are P9. Each R step's acceptance below is part of that phase's gate. This file stays the detailed design and history of R3 to R5.

Step 3 of the Rust roadmap (after `DECLARATIVE_NODES.md` and `RUST_CORE_DRAFT.md`). The goal: everything that decides *what* the graph is and *what* happens to it lives in `weave-core`. Qt keeps *drawing* it and turning input events into calls. A second front end (GPUI, a web view, a TUI) then needs a renderer, not a re-implementation.

## Where Weave stands

Measured on `dev_gui` (source only, tests excluded):

| Package | Python lines | Files importing PySide6 |
|---|---|---|
| `canvas` | 14,948 | 30 / 37 |
| `node` | 13,665 | 19 / 23 |
| `library` | 9,951 | — |
| `plugins` | 7,433 | — |
| `themes` | 5,677 | — |
| `engine` | 4,104 | 2 / 16 |
| `widgetcore` | 3,582 | 10 / 12 |
| `panel` | 3,524 | 10 / 11 |
| `widgets` | 3,460 | — |
| `group` | 3,087 | — |
| `spec` | 1,547 | 1 / 6 |

About 62,000 of the 74,500 lines in `weave/` are in files that import PySide6. Rust held the engine draft (`weave-core`, about 3,000 lines, plus 800 lines of bindings).

## What moves, and where

| Responsibility (today) | Qt-entangled because… | Moves to | Phase |
|---|---|---|---|
| Wiring, dirty, pull, caches (`engine/dataflow.py`) | — | `weave_core::engine` | R2 (draft) |
| Evaluation fence (`EvaluationContext`, `_fence_token`) | a QObject counter raised and lowered by hand | `weave_core::fence`: tokens that release on drop, one in every `Job` | **R3 (done)** |
| Undo manager (`canvas/undo_manager.py`) | `QTimer` macro closing, merge window, restore settling | `weave_core::history`: a state machine, the clock in the host | **R3 (done)** |
| Undo commands (`canvas/undo_commands.py`) | act on `QGraphicsItem`s and `WidgetCore` | `weave_core::document`: operations with inverses, by uid | **R3 (done)** |
| Mirror semantics (`panel/mirror_*`) | clone widgets, forward signals | `weave_core::bindings`: surfaces and events | **R4 (done)** |
| Canvas undo state machine (`UndoManager` timers) | six `QTimer.singleShot` callbacks + a merge timer | `weave_rs.History` over the Python commands; one timer | **R5a (done)** |
| Undo waiting on unrelated computes (global fence) | one counter for the whole scene | waits scoped to the edit's cascade (`fence_scope`, `Engine::fence_count_for`) | **R5b (done)** |
| Canvas evaluation results and computes (`node/base.py`, `threaded.py`) | Python caches, Qt workers with hand-taken fence holds | engine cache, `prepare_with` / `Job::run` / `abandon`, job tokens | **R5c-1 (done)** |
| Canvas input gathering (`_gather_inputs`) | Python reads wires and widgets, casts in Python | engine ports, wires and params; `prepare_host` gathers with the registry's casts | **R5c-2 (done)** |
| Multiprocess evaluations, leak repair | hand-taken subprocess hold; scene-walk audit that zeroes the fence | engine job token; exact `reclaim_leaks` | **R5c-4 (done)** |
| Canvas pulling, dirty marking, scheduling | recursive `request_data` / `set_dirty`, scheduler | engine propagation, `Event::Dirty` | R5c-3 (state, wires, pull plan: done), R5c-5 (dirty flag and walk: done), R5c-6a (all flags: done), R5c-6b (scheduling from events, with R5d) |
| Canvas commands (`undo_commands.py`) | act on `QGraphicsItem`s | `document` ops recorded by the same history | R5d |
| Dynamic structure (`spec/structure.py`) | Qt port objects | engine: add/remove/retype ports, parking | **R6 (P1a, done)** |
| Control layout (`widgetcore/spec_render`) | built as Qt forms | a control schema from `NodeDef` that any renderer reads | R7 (schema and Qt form: P1b, done; non-Qt renderer: P9) |
| Session, layout, recovery (`canvas/session.py`, `serializer.py`) | scene walk | `document` snapshot + history revision | R8 |
| Groups, actions, `on_finished`, process execution | Qt objects | engine/document | **R9 (C2, done; dynamic definitions with P1a)** |
| A second host | — | GPUI over `weave-core` | R10 |

## R3 and R4 (this step)

**`fence.rs`.** `Fence::acquire()` returns a `FenceToken` that releases on drop. Every engine `Job` carries one, so a finished, dropped or panicked job releases its token. Python: `Engine.fence_count()`, `with Engine.hold_fence(): ...`.

**`history.rs`.** The Python `UndoManager`'s decisions as a state machine:

- the auto macro closes after two idle-fence ticks without growth;
- explicit macros close only after `end_macro`;
- changes to the same value merge inside a 600 ms window, and `Coalesce::Run` folds an unbroken run;
- during a restore, value echoes are dropped and structural edits deferred, then replayed when it settles;
- a restore settles after two idle-fence ticks and one quiet tick; UI-only entries skip the fence wait;
- fence waits are capped by a time budget (120 s);
- it keeps a revision, a clean mark and a bounded stack, and marks the session dirty when the clean state is lost;
- a failed undo or redo keeps its entry.

The host calls `tick(now, fence)`; nothing in it sleeps or posts.

**`document.rs`.** Edits as `Op`s on the engine, addressed by uid, each returning its inverse. Removing a node captures a snapshot (class, title, parameters, kernel state, state, layout) and its wires; undo rebuilds it through a `NodeFactory`. The native catalog is one factory; Python supplies one for `NodeDef`s.

**`bindings.rs`.** Surfaces (node body, mirror, any view) per node:

- a write is validated (read-only and disabled controls refuse), recorded with the binding's coalescing rule, and shown on every other surface — never echoed to the writer;
- `refresh` pushes values changed by undo, redo or loads, and closes surfaces of removed nodes;
- displays and streams fan out;
- actions are forwarded to the node;
- visibility and enabled flags, and structure rebuilds, reach every surface.

**Python.**
- `weave.engine.rust_document`: `RustDocument`, `RustBindings`, `Surface`. No Qt.
- `weave.canvas.rust_history_pump.HistoryPump`: the one `QTimer`. It counts the canvas fence for Qt workers.

**Tests.**
- Rust: 47 unit tests (16 history, 11 document, 9 bindings, 3 fence, and the earlier 8), plus the existing integration tests.
- Python: 22 in `tests/test_rust_document.py`. Seven of them run the same edit scripts through the real Python `UndoManager` (offscreen Qt) and through the Rust history, and compare undo depth, redo depth, revision, dirty flag and the size of the top entry.
- The existing 15 parity tests in `tests/test_rust_backend.py` still pass.

## R5: the canvas on the engine

R5 is split so each step ships behind the flag with the existing suites green.

### R5a (done): the canvas history on `weave_core::history`

`UndoManager` was two things: the **wiring** (connect each node's `WidgetCore.value_changed`, diff against per-widget baselines, follow ports and late widgets, re-wire after a restore) and the **state machine** (macro closing, the merge window, `coalesce_undo` runs, restore dropping and deferring, revision and clean mark, the fence budget).

`weave.canvas.rust_undo_manager.RustUndoManager` subclasses `UndoManager`, keeps the wiring, and hands the state machine to `weave_rs.History` — the same `weave_core::history` as R3, over Python command objects:

- A recorded command is both the forward and the inverse operation of its change; `undo()` and `redo()` return the commands to call `.undo(canvas)` / `.redo(canvas)` on, in order.
- A merged change keeps its first command as inverse and the latest as forward; `entries()` shows both, and the manager folds them (`mergeWith`) when it presents a stack entry.
- A `coalesce_undo` rule is evaluated when the change is pushed and sent as `run` or `run_break` (new `Coalesce::RunBreak`).
- The six bare `QTimer.singleShot` callbacks and the merge timer become **one timer owned by the manager**: 0 ms while a macro or restore can progress, 500 ms while the fence is busy (a fallback), stopped while idle or while an explicit macro waits for `end_macro` (`History::awaiting_end_macro`). `EvaluationContext.released` (every release), `idle` and `compute_finished` wake it.
- A forced close (fence budget spent) releases exactly the stranded tokens (`EvaluationContext.reclaim_leaks`, R5c-4) instead of running `_audit_fence_holders`.
- `_undo_stack`, `_redo_stack`, `_restoring`, `_quiescence_pending`, `_in_macro`, `_deferred_pushes`, `_max_fence_retries` and the old callback names stay as views, so the suites run unchanged.

`WEAVE_RUST_UNDO=1` selects it through `create_undo_manager()` at both construction sites (`Canvas.__init__`, `CommandsMixin`); without the extension it falls back to the Python manager with a warning.

**Result:** the full suite gives the same result with the flag off and on: 1,246 passed, 13 skipped, and the same 19 failures and 22 errors, all from optional pieces missing here (the Silk plugin, polars) and identical to the run before this work. `tests/test_rust_undo_manager.py` runs eleven scripts through both managers and compares depths, revision, dirty flag, label, top entry **and every command undone or redone, with its values**: identical.

**Deliberate differences under the flag:** a failed undo keeps its entry; an explicit macro waits for `end_macro`; the fence budget is time without progress (20 × 500 ms, settable through `_max_fence_retries`) with a 120 s hard limit.

### Fence: holds instead of hand counting, a budget that follows progress (done)

**Python (`weave/evalcontext.py`).** `EvaluationContext.hold(owner, label)` returns a `FenceHold`:

- It is released by `release()`, by leaving a `with` block, by removing its node (`release_owner`), or, as a safety net, when it is collected (logged).
- Releasing twice is a no-op, so no path can release another's token. A release after `force_reset` is harmless too.
- It records owner, label and start time: `holders()` / `describe_holders()` give "Fetch (a3f2c1d0) worker 9.8s".
- `released` fires on every release, `idle` at zero.

The five hand-counted sites now hold:

- `BaseControlNode` evaluate (a `with` block);
- `ThreadedNode` worker (`_worker_fence_token` *is* the hold);
- `MultiprocessNode` passthrough and subprocess;
- `WidgetCore.apply_port_value`.

The node's `_fence_token` is derived from the context, so the audit's count and the context's can no longer disagree. `_increment/_decrement_eval_fence` remain as a balanced legacy pair. Anonymous `acquire()`/`release()` stay for outside callers; only those (or holds whose owner died) can still leak, and `force_reset` reports them by name.

**Rust (`fence.rs`).** `Fence::acquire_for(owner)`; every engine job's token names its node ("Title (uid)"); `Fence::holders()`; Python `Engine.hold_fence(owner)` and `Engine.fence_holders()`.

**History (`history.rs`).**

- `fence_budget_ms` (10 s) is a budget **without progress**: a change of the fence count, or the macro growing, restarts it.
- `fence_hard_limit_ms` (120 s) ends any wait, so a node re-firing forever still cannot hold undo hostage.
- `min_busy_ticks` (3): a wait ends only after three busy ticks since the last progress (three in total for the hard limit), so one late tick after a stalled event loop cannot force a close.
- The same `FenceWait` drives macros and restores.

**Timer.** `RustUndoManager` wakes on every `released`, so progress is never missed. The busy poll is back to the Python manager's 500 ms, as a fallback only. A spent budget logs who holds the fence.

**Tests.**
- `tests/test_fence_holds.py` (12): idempotent release; signals; attribution; collection safety net; dead owners; force-reset; node removal; legacy pair; worker hold.
- `RustUndoManager` (in the same file): a 1.5 s cascade outlives a 0.5 s budget, a stuck fence is named, and a release wakes the history between polls.
- Rust: holders; progress, hard limit and stall guard (4 new history tests).

### R5b (done): an undo step waits only for its own cascade

Every macro and every restore waited on the *whole* fence, so an unrelated long compute (an LLM node mid-generation) held every undo step until the budget ran out. Engine jobs were not needed to fix this: the commands already say which nodes they touch, the canvas graph says what is downstream of them, and every fence hold now knows its owner.

**Canvas (`weave/canvas/fence_scope.py`).** The history now waits for what the pending commands touch: `History.pending_ops()`, i.e. the open macro's changes and the entry being undone or redone. Their nodes come from `get_affected_node_uuids()`, now reported by the connection, port, property and title commands too. The scoped count is:

- the holds of those nodes;
- the holds of everything downstream of them;
- the upstream computes that a waiting (dirty or queued) cascade node is blocked on at its barrier, followed transitively;
- every hold nothing is known about: anonymous tokens, holds without an owner, holds whose owner died, owners that are not graph nodes.

A dataflow command that names no node makes the scope unknown, and the whole fence is counted, as before. UI-only commands add nothing, so a move no longer waits on computes either. Scoping is on by default under `WEAVE_UNDO_SCOPED_FENCE=1`; set it to `0` to wait on the whole fence again. A failure while computing the scope also falls back to the whole fence.

**Rust (`weave_core`).**

- Job tokens carry their node's uid (`Fence::acquire_node`, `Fence::count_where`).
- `Engine::cascade_of(uids)` returns the nodes, their downstream, and the computing upstream nodes that a dirty cascade node needs.
- `Engine::fence_count_for(uids)` is the scoped count.
- `History::pending_ops()` returns the forward and inverse ops of the macro and of the restoring entry.
- `Document` uses the scoped count by default (`fence_count()`, `set_scoped_fence(false)`).
- From Python: `Engine.cascade_of`, `Engine.fence_count_for`, `Document.fence_count`, `History.pending_ops`.

**Tests.**
- `tests/test_fence_scope.py` (9) on a real canvas with two chains and a `ThreadedNode` that computes until released:
  - an edit of the other chain closes its macro while the Python manager still waits;
  - an edit upstream of the compute waits;
  - a node blocked at its barrier waits for its blocker;
  - an undo settles past an unrelated compute;
  - unknown scope and anonymous tokens still wait;
  - the switch;
  - the engine's scoped count.
- Rust: two `document` tests (an unrelated job, an upstream job the cascade needs), one `fence` test, one `history` test.

**Not covered by scoping.** An evaluation that is queued but holds no token yet, and is not downstream of the edit, was not counted before either; the stability ticks cover it as they always have.

### R5c-1 (done): canvas evaluations run as engine jobs, results live in the engine

Behind `WEAVE_RUST_CANVAS=1` each canvas gets a `weave_rs.Engine` (`weave/canvas/rust_canvas.py`). Every eligible node that joins the canvas gets an engine node and an `EngineLink` (`weave/engine/engine_link.py`, Qt-free). An undoable delete unlinks the node and hands its cache back to Python.

- **Results.** `DataFlowCore._cached_values` is now a property. For a linked node it is a view on the engine node's cache (`EngineCache`). Timestamps and source states are kept beside it. Every read and write in the canvas reaches the engine:
  - `request_data`, `_preserve_valid_values`, a state transition's `clear()`, `_on_port_removed`'s `pop()`;
  - the worker callbacks' `_cached_values = new_cache`;
  - `_invalidate_cached_entries()`, which replaces the loops that set `is_valid = False` on the entries.
- **Computes.** `DataFlowCore._run_compute` and the `ThreadedNode` worker run `compute` as an engine job: `Engine.prepare_with` (inputs the host gathered; nothing pulled), then `Job.run` on the worker or on the GUI thread, then `Engine.abandon`.
  - `CanvasKernel` calls the node's own `compute` on exactly the objects the canvas gathered. They never cross into Rust.
  - The outcome is applied by the existing Python path, so the ERROR state, `last_error`, pending re-runs and cancellation behave as before.
  - A hold that is dropped without being released still gives its job back.
- **The fence.** A job's token is the evaluation's fence hold:
  - `EvaluationContext.attach_engine` counts engine tokens and names them ("Double (…) worker 0.4s");
  - the scoped undo wait counts them by node;
  - `force_reset` never touches them (they cannot leak);
  - a node's `_fence_token` includes them, so the Python leak audit does not mistake a running job for a leak.

  The `ThreadedNode` worker no longer takes a Python hold.
- **Not linked** (Python path, unchanged): multiprocess nodes, and classes that override `evaluate` or `request_data`. Mixed graphs work, because every read goes through `request_data`.
- **Rust.** `Engine::prepare_with` / `prepare_labelled`, `abandon`, `cache_entries`, `replace_cache`, `set_cache_entry`, `remove_cache_entry`, `set_cache_valid`; Python `Engine.fence_tokens()` gives the node uid of each token.

**Results.** The full suite gives the same result with `WEAVE_RUST_CANVAS=1` as without it (see the commit for counts). `tests/test_rust_canvas.py` (15) covers what is linked, results in the engine, sync and threaded jobs and their tokens, failure and recovery, cancellation and re-run, state transitions on the engine cache, unlink/relink, removal, mixed graphs, a dropped hold, the leak audit, and scoped undo waits on engine jobs. Rust adds three engine tests.

### R5c-2 (done): the engine gathers a linked node's inputs

`EngineLink.begin_gathered` replaces `_gather_inputs` for linked nodes whose class does not gather by itself:

1. **Pull.** Each connected input's source is asked for its value (`request_data`), as before, so a dirty source still evaluates first. Since R5c-3 the engine plans these pulls (below).
2. **Mirror.**
   - Ports, including dynamic ones, are set only when they change: `Engine::set_ports` keeps the wires of names that remain and cuts both ends of the others.
   - Wires to other linked, non-disabled nodes become engine wires.
   - Widget values (`INPUT`, `BIDIRECTIONAL`, `INTERNAL` bindings) become engine parameters (`Engine::set_params`).
   - Port types and casts from the port registry are synced first, and ports re-resolve when new types appear.
3. **Gather.** `Engine::prepare_host` gathers by the engine's rules, which were already rule-for-rule `_gather_inputs`:
   - wires, with the registry's casts and the GUI-thread/subprocess refusals through the cast hook;
   - parameters backing unconnected or `None` inputs;
   - `INTERNAL` parameters under their names.

   The engine is **host-driven** (`set_host_driven`): a pull serves the cache and never evaluates.
4. **Overrides.** A source the engine does not hold (an unlinked node, a disabled one) is handed in as an override, already converted. `DisabledMarker` becomes `None`, as before.
5. **Errors.** A failed gather is a failed job (`Job.error()`). The canvas raises exactly what the Python gather would have: the converter's `PortCastError`, kept by the cast hook.
6. **`_after_gather(gathered)`** is a new `DataFlowCore` hook, called by both gathers. The declarative host records its structure keys there instead of overriding `_gather_inputs`.

**Ownership.** The canvas owns its `CanvasEngine`. Everything that outlives a call holds the canvas engine weakly: the engine's cast hook, the signal slots, and `EvaluationContext.attach_engine`'s node lookup. Python's collector cannot see inside the Rust engine, so a strong reference stored there could never be collected. A test checks that a canvas with an engine is collected.

**A Weave bug found on the way.** `_PoolManager.shutdown` iterated its `WeakSet` of live workers as if it held weak references and called each one. Any multiprocessing worker still alive at shutdown therefore made a clean release report failure. It showed up when the flag changed the garbage collector's timing in the full suite. The same order of two tests fails without the flag too. Fixed, with a regression test in `tests/test_shutdown_owners.py`.

**Tests.** `tests/test_rust_canvas.py` (21, six of them new):
- the engine's wire, the int → float cast, the widget fallback and the `INTERNAL` control on a real `PythonArithmeticNode`;
- a registry cast and a failed one, giving the same result and the same `PortCastError` with the flag off and on;
- a disabled linked source handed in by the canvas with its port default;
- a dynamic port added to a wired node;
- a canvas with an engine is garbage-collected.

In the gather, cast and declarative-node suites, linked nodes took the engine gather 43 times and the Python one never. Rust adds four engine tests (host-driven gather, a `None` override falling back to its parameter, ports changing under their wires, a failed host gather).

### R5c-4 (done): multiprocess nodes as engine jobs; an exact leak reclaim

Done before R5c-3, which is the riskiest step (see below). With R5c-4, every canvas evaluation is an engine job.

- **Multiprocess nodes are linked.** `_MultiprocessingMixin._start_worker_evaluation` takes an engine job instead of a hand-taken hold. The engine gathers the inputs, or the class's own gather is used, as with any linked node. The job's token is the fence hold while the subprocess computes, and the result lands in the engine through the cache view. Intermediate frames write into the engine cache too.
- **`EvaluationContext.reclaim_leaks(scene)`** replaces `_audit_fence_holders` in `RustUndoManager`. Every hold names its owner, so the repair is exact. It releases:
  - anonymous `acquire()` tokens;
  - holds whose owner died;
  - holds of nodes no longer in the scene.

  It never touches a live node's hold (a long compute is not a leak) or an engine job's token. The Python manager keeps its audit, which zeroed the whole fence whenever no node in the scene counted a token.
- **Fixed after R5c-4: the process bridge could not dispatch.** `MultiprocessingWorker` handed a plain `mp.Event` (the cancel token) and `mp.Queue` (intermediate frames) to `Pool.apply_async`. Python refuses both ("Condition objects should only be shared between processes through inheritance"), so every real subprocess run ended in ERROR, with or without the flags. The existing tests exercised only the pickling contract. Now:
  - both objects are proxies of one shared `Manager` (`_PoolManager.get_manager`), which pickle into a pool worker with each task;
  - a proxy whose manager is gone reads as cancelled;
  - the manager is registered with the shutdown registry before the pool, so the registry, which releases in reverse order, stops the pool first and then the manager.

  `tests/test_multiprocess_dispatch.py` (10) spawns real pool workers, with the Rust canvas off and on. It covers a result, progress and a preview frame before the result, cancellation of a running subprocess, a clean shutdown of pool and manager, and the release order. Without the fix the first test fails.

**Tests.**
- `tests/test_rust_canvas.py` (21): the multiprocess node dispatches under an engine job ("subprocess" token, the node's `_fence_token`, the result in the engine, the fence idle afterwards).
- `tests/test_fence_holds.py` (13): exactly the stranded tokens are reclaimed; a live owner's hold survives a spent budget.

### R5c-3 (done): the engine holds the dataflow state and plans the pulls

Scope as built, under `WEAVE_RUST_CANVAS=1`. Dirty *propagation* did not move: the canvas still walks downstream, schedules and runs its per-node hooks (cancel-on-dirty, pending re-runs, the restore guard). What moved is everything a pull decides on.

- **State, written through.** `DataFlowCore._is_dirty`, `_is_computing`, `_manual_mode`, `_state` and `_disabled_behavior` are properties (`_mirrored`). Each write goes to the engine at once (`EngineLink.mirror`: `set_dirty_flag`, `set_busy`, `set_manual`, `set_state_quiet`, `set_disabled_behavior`), with no events, no propagation and no snapshot. Reads stay on the Python copy.
- **Values, owned.** A linked node's `_last_valid_values` and `_port_defaults` are views on the engine node (`EngineValues`, like the cache in R5c-1). Attach adopts what Python held; detach hands it back as plain dicts.
- **Wires, eager.** `BaseControlNode.on_port_connection_changed` calls `EngineLink.wires_changed`, so a connect or disconnect reaches the engine before any gather. A node that rejoins (an undone delete) wires itself and the linked nodes it feeds. A host-driven engine no longer dirties anything when it is wired: the host keeps the flags.
- **Disabled sources, read by the engine.** A disabled linked source stays wired. The engine serves its last-valid value, its default, `None`, or (for `PROPAGATE_DISABLED`) nothing, which falls back to the widget value, as Python does. One exception is kept by the canvas: a disabled source already in `visited` serves its cache, because `request_data` checks for cycles first.
- **Pulls, planned.** For each linked source, in port order, `EngineLink.pull_source` asks `Engine.plan_pull(source, visited)` which nodes a `request_data` on it would evaluate: the depth-first post-order the recursion takes, skipping visited, disabled, manual (unless passing through), computing and busy nodes. The canvas then runs that list through each node's own `evaluate`, checking the conditions again just before each step. Unlinked sources are still pulled by `request_data`. The plan is made once without `visited`; only if it reaches visited nodes is it made again with just those, so a cascade costs O(nodes), not O(nodes × visited).

What the plan fixes: on the Python path, a pull of a 600-node chain runs out of stack at depth ~330. The failure is caught by `evaluate`'s handler, and the pull returns a wrong value (327) with a logged error. On the engine, a 2 000-node chain is a loop and returns 2 000. Cost: about 70 µs per node on a 300-node chain pull, against 37 µs on the Python path (engine calls per evaluation: mirror writes, the plan, the gather). The profiling pass below brings it to 39 µs against 28 µs.

Tests:
- `tests/engine.rs`: flags without side effects; disabled values served from host-stored values; the plan order (visited, busy, manual, passthrough, disabled); a 20 000-node plan; wiring that leaves the dirty flags alone.
- `tests/test_rust_canvas.py`: the flags written through; values in the engine and back on detach; eager wiring and rewiring on rejoin; all four disabled behaviours read by the engine; the planned order equal to the Python recursion's on a mixed diamond (flag off and on); a manual node skipped; the 2 000-node chain.

### Profiling pass (done, before R5c-5)

Measured with `tests/perf/perf_rust_canvas.py`: a 200-node chain of synchronous nodes, median µs per node evaluation, GC off, 60 runs.

| Path | Pull before | Pull after | Edit cascade before | Edit cascade after |
| --- | --- | --- | --- | --- |
| Python (`WEAVE_RUST_CANVAS=0`) | 29.6 | 27.5 | 65.9 | 56.5 |
| Engine (`WEAVE_RUST_CANVAS=1`) | 67.1 | 39.3 | 92.9 | 70.9 |

"Pull" dirties every node and pulls the last one. "Edit cascade" dirties the head and lets the scheduler run the cascade on the event loop until the fence is idle, as an edit does. The Python row did not change; its differences are run-to-run noise.

Where the extra time went, and the fix for each:

- **Function-level imports on every gather.** There were six per evaluation (in `begin_gathered`, `_source_of` and `CanvasEngine.before_gather`), and each went through PySide's import hook. They are now module-level imports, or one-time lazy imports for the port registry.
- **Each input's source looked up twice,** once in `linked_sources` and again in the gather loop, each time through the `runtime_checkable` `EvaluatableNode` check (a slow `isinstance`). Now there is one pass, and a linked source skips the check.
- **The source's ports re-synced on every gather,** even when the wire was already in place. They are now synced only when a wire is made.
- **`set_params([])` on every gather** of a node without widget values. It is now sent once.
- **Flag writes that change nothing still reached the engine.** The write-through property now compares the old value first. This is safe because a host-driven engine never changes these flags itself.

What is left is about 12 µs per evaluation in a pull and about 14 µs in a cascade. It is the job itself (`prepare_host`, `run`, `abandon`), the four flag writes that do change, the cache store and the fence's `released`/`idle` signals. R5c-5 and R5c-6a removed the Python copies of the flags.

`tests/test_rust_canvas.py::test_a_repeated_gather_makes_no_redundant_engine_calls` pins the removed calls; it fails on the code before this pass.

### R5c-5 (done): the engine owns the dirty flag and makes the walk

Under `WEAVE_RUST_CANVAS=1`:

- **The dirty flag lives in the engine.** For every node the canvas engine holds, `DataFlowCore._is_dirty` reads and writes the engine; there is no Python copy. Attach adopts the flag, and detach hands it back.
- **The walk is one engine call.** `_mark_downstream_dirty` calls `Engine.walk_dirty(root)`. That marks the closure and returns every node the Python walk would reach, in its order: outputs then wires, each node reached once, only a node the walk turned dirty is expanded. Each visited node's own `set_dirty` then runs, and finds its flag set. So the hooks are unchanged and run in the same order: scheduling, cancel-on-dirty, manual repaint, the library file nodes' dry runs.
- **Foreign nodes.** A canvas node with its own `evaluate` or `request_data` joins the engine as a foreign node (`EngineNode`). The engine holds only its wires and dirty flag. It is *opaque*: no plan enters it, and it is never gathered or computed. Its wires are mirrored like a linked node's, so a cascade passes through it.
- **Fallback.** An evaluatable node the engine cannot represent sets `CanvasEngine.walks` to false, and that canvas keeps the Python walk; the flag still lives in the engine. `WEAVE_ENGINE_WALK=0` forces the Python walk, for comparison.
- **Restore guard.** It stays where it was, at the top of `BaseControlNode.set_dirty`. A restore is scene-wide, so a walk that starts during one stops before the engine.

**One behaviour difference.** The engine sets every flag in the cascade before the first hook runs. The Python walk sets them as it goes. So a hook may now see a node on another branch already dirty. This matters only for hooks that pull upstream (the library file nodes' dry runs): they now find a consistently dirty upstream, and evaluate it rather than read a stale cache.

**Cost.** An edit cascade on a 200-node chain costs about the same as the Python path: 64 µs per node against 66 µs. With the Python walk it was 73 µs.

Tests:
- `tests/engine.rs`: the walk's visit order and expansion rule on a diamond with an already-dirty node, and opaque nodes never planned.
- `tests/test_rust_canvas.py`:
    - the hooks run in the same order with the engine walk as with the Python walk, on a graph with synchronous, threaded, manual and foreign nodes;
    - the flag is read and written in the engine, and handed back on detach;
    - a cascade reaches through a foreign node;
    - an evaluatable node the engine cannot hold keeps the Python walk;
    - nothing is marked during a restore.

What did not move: the scheduler, which still runs from the hooks. (The other flags moved next, in R5c-6a.)

### R5c-6a (done): every dataflow flag of a linked node lives in the engine

`_is_computing`, `_manual_mode`, `_state` and `_disabled_behavior` of a linked node now read from and write to the engine (`EngineLink.read` / `mirror`), as `_is_dirty` does since R5c-5. A linked node has no Python copy of any dataflow flag. `_state` comes back as the Python enum member itself, so `is` comparisons keep working.

Attach adopts what the node held, and detach hands every flag back. A foreign node keeps these four in Python, since the engine never pulls it; only its dirty flag is in the engine.

**Cost.** About 3–4 µs per node in a pull (p10 37 → 40–42 µs). An evaluation makes about eight flag reads, five of them `_state`, at about 0.5 µs each. Nothing measurable in an edit cascade (63–69 µs, against 62 µs on the Python path).

**Test.** `test_a_linked_nodes_flags_are_read_from_the_engine` writes each flag in the engine and reads it in Python, then checks they come back on detach.

### R5d: the document becomes the model (full inversion, in steps)

The aim of R5d is for the canvas to edit the graph only through `weave_core::document` ops, and for the Qt scene to follow the document. That is what lets a second front end (R10) edit the same live graph and share its undo history. It goes in steps, each one leaving the canvas working:

| Step | What moves to native ops | What the canvas does instead |
| --- | --- | --- |
| R5d-1 (done) | Nothing yet: one history for both | Records its commands as host ops in the engine's document history |
| R5d-2 (done) | Widget values: `WidgetValueCommand` → `SetParam` | A user edit is recorded as an op; undo sets the engine param and the widget follows it (with R5c-6b) |
| R5d-3 (done) | Connections: `AddConnection` / `RemoveConnections` → `Connect` / `Disconnect` | Trace items are made and removed from document events |
| R5d-4 (done) | Title, state, layout → `SetTitle`, `SetState`, `SetMeta` | Scene items follow the ops |
| R5d-5 (done) | Ports: new `AddPort` / `RemovePort` ops | Port items follow the ops |
| R5d-6 (done) | Nodes: `AddNode` / `RemoveNode` with a Python `NodeFactory` that builds Qt nodes | Node items are made and removed from document events |
| R5d-7 (decided) | Node properties stay host ops in R5 | The only ones left are header colours (`set_header_color_by_index`, `set_config(header_bg=…)`): presentation, which a second front end needs only once a saved document carries it. The colour joined the node's document layout (`NodeMeta.color`, `SetColor` ops) in C1 |

R5c-6b (the canvas reacting to engine events) arrives with R5d-2: it is the first step where the engine, not the canvas, changes something the scene shows.

### R5d-1 (done): one history, on the document

- **Host ops.** `weave_core::document::Op` gains `Op::Host(HostOp)`: a host command kept as it is, with its forward op redoing it and its inverse undoing it. `Document::apply` refuses one (`DocError::HostOp`): only the host can apply it. `Document::record_host` records an already-applied command, and `Document::apply_native` applies a native op for a host that runs a step itself.
- **One binding for both kinds of history.** `weave_rs.History` now holds the document's `Op` type. A Python command is stored as `Op::Host`, so existing callers see no difference. `History.on_engine(engine)` makes a history that *is* the document history over that engine. Its entries can hold native ops, handed to Python as `DocOp` handles and applied with `history.apply(op)`, which locks the engine for that one op. `history.edit(ops, ...)` applies native ops and records them as one change.
- **The canvas history.** With both flags on, `RustUndoManager` uses `History.on_engine(canvas.canvas_engine.engine)`. Its undo loop applies a `DocOp` through the history and calls a host command's own `undo`/`redo`, as before. The stack views show a native change as a `DocChange`. No Python code ever runs under the engine lock.
- **No behaviour change.** Every canvas command is still a host op until its own step.

Tests:
- `document.rs`: a macro mixing a native op with a host op. The document's own undo refuses it and puts the entry back; the host undoes it step by step.
- `tests/test_rust_undo_manager.py`:
    - on an engine canvas the manager's history is the document's;
    - a native op (a title on the engine node) and a host command in one macro are undone and redone together, and the stack view shows a `DocChange` beside the command;
    - a native op that cannot apply records nothing.

### R5d-2 (done): widget values are `SetParam` ops

- **Recording.** A user's edit of a linked node's widget is recorded as `SetParam(new)`, with inverse `SetParam(old)`, instead of a `WidgetValueCommand`. Old is the manager's baseline, as the command used. `RustUndoManager._push_value_natively` syncs the node's parameters, puts the edited one at the old value, and records the op with `history.edit`. So the recorded inverse is exactly what the command would have undone to. Coalescing (merge window, coalescing runs) works on the native change as it did on the command: first old value, last new one.
- **Undo and redo.** The history applies the op to the engine. The engine emits `Event::Param` (new), and `CanvasEngine.pump` puts the engine's value into the widget with `apply_port_value`, which is what `WidgetValueCommand.undo` did. The widget's own evaluation policy then dirties the node through the canvas walk, as before. Baselines follow, as for the command.
- **Fallback.** A control the engine holds no parameter for, or a node that is not linked, records the command, as before.
- **Engine.** A host-driven engine's `set_param` no longer dirties anything: its host dirties through its own walk once it has shown the value, so hooks run once. A not host-driven engine is unchanged. `record_events(on, kinds)` keeps only the kinds a host drains; the canvas records only `param`.

This is also R5c-6b for parameters. When another front end sets a parameter through a document op, the canvas shows it and evaluates through the same pump.

Tests:
- `tests/engine.rs`: a parameter edit is an event, and a host-driven engine leaves dirtying to its host.
- `tests/test_rust_undo_manager.py`:
    - a widget edit is recorded as a `SetParam` change;
    - undo puts the engine parameter back, the widget follows and the node evaluates again; redo does the same forward;
    - a drag of edits merges into one change (first old value, last new one).

### R5d-3 (done): connections are `Connect` / `Disconnect` ops

- **Recording.** A new connection (`AddConnectionCommand`) or removed ones (`RemoveConnectionsCommand`) between two nodes the engine holds are recorded as `Connect` / `Disconnect` ops. The scene changed first, and the engine with it (its wires follow the scene, R5c-3). So each wire is put back as it was, and the ops move it again. The recorded inverse is then the engine's own record, matching the commands: undoing a new connection only cuts it, and undoing a removal reconnects what was removed.
- **Undo and redo.** The history applies the op, the engine emits `Event::Wire(dst, input)` (new), and `CanvasEngine.pump` makes the trace into that input match the engine's wire. It removes, replaces or creates the trace through `ConnectionFactory`, with `trigger_compute=True`, as the commands did. An edit the scene made itself (eager rewiring) drops its own events, so there is nothing to redraw.
- **Fallback.** A connection with an end the engine does not hold records the command, as before. If rewinding fails, the engine is re-synced from the scene.

Tests:
- `tests/engine.rs`: making and cutting a wire are events; cutting nothing is not.
- `tests/test_rust_undo_manager.py`:
    - a new connection is a `Connect` change; undo cuts the wire and removes the trace, and redo brings both back, with the node evaluated each time;
    - removed connections come back on undo and go again on redo.

### R5d-4 (done): title, state and layout are `SetTitle` / `SetState` / `SetMeta` ops

The same pattern as R5d-2 and R5d-3: the scene changes first, then the edit is recorded by putting the engine or document back as it was and applying the op. Undo and redo apply the op, and the scene follows.

- **Title.** A rename (`NodeTitleCommand`) becomes `SetTitle`. The engine emits `Event::Title`, and the pump renames the node the way the command did: header text, layout, `title_changed`.
- **State.** A state change (`NodePropertyCommand(..., "set_state", ...)`) becomes `SetState`. A host-driven engine does not set the state when asked. It emits `Event::State(requested)`, and the pump calls the node's own `set_state`. That runs the snapshot, the dirty walk and the repaint, and writes the state into the engine, so nothing is skipped by the early "already in that state" return. Recording puts the engine at the old state for the inverse, then back at the new one, which a linked node reads its state from.
- **Layout.** Moves, resizes and minimize toggles (`MoveNodesCommand`, `ResizeNodeCommand`, `ToggleMinimizeCommand`) become `SetMeta`. Layout is held by the document only, so it raises no engine event: the canvas tells the document a node's layout before the edit (`history.set_meta_quiet`). After applying a layout op, it puts the node where the op says: position, the size when the op carries one (a move carries none), and minimized or not.
- **Not moved.** Other node properties (`NodePropertyCommand` with header colours and other methods) stay host ops (R5d-7).

**The stack views keep their shape.** `_undo_stack` / `_redo_stack` show each native change as the command it replaced, rebuilt from its ops and marked `_native`: `WidgetValueCommand`, `AddConnectionCommand`, `RemoveConnectionsCommand`, `NodeTitleCommand`, `NodePropertyCommand`, `MoveNodesCommand`, `ResizeNodeCommand`, `ToggleMinimizeCommand`. They are descriptions: undo and redo go through the history. `History.entries()` reports every op of a native change (two lists per change), so a multi-node move is described in full. Code and tests that read an entry's type or fields (`old_value`, `_connections`, ...) see what they always saw.

Tests:
- `tests/engine.rs`: a host-driven engine asks its host for a state change and reports a rename.
- `tests/test_rust_undo_manager.py`:
    - a rename is a `SetTitle` change, and undo/redo rename the node;
    - a state change is a `SetState` change run by the node itself: undo goes back through `set_state`, and `state_changed` fires;
    - a move, a resize and a minimize are `SetMeta` changes, and three undos put the node back as it was.

### R5d-5 (done): ports are `AddPort` / `RemovePort` ops

- **Ops.** `AddPort { uid, name, datatype, output, description }` adds a port at the end of its side, and its inverse removes it. `RemovePort` removes a port and cuts its wires; its inverse adds the port back at the end and reconnects every wire it had. The description is the host's (a tooltip), carried by the op so an undone removal restores it. `Engine::add_port` / `remove_port` emit `Event::Ports`, for other front ends.
- **Recording.** `AddPortCommand`, `AddPortsCommand` and `RemovePortCommand` on a linked node become these ops. The engine is brought to the scene as it was before the edit (a removed port back, with the wires the command saved), then the ops make the edit. After an applied port op the scene port is added or removed to match, and the link forgets its ports, so the next gather re-syncs the engine's port order from the scene. As with `RemovePortCommand.undo`, a port brought back goes at the end.
- **Context.** Nothing in Weave records these commands today: dynamic ports change as a consequence of a widget edit, which R5d-2 already covers. The ops are for plugins that push the commands and for other front ends.
- **A bug fixed on the way.** `RemovePortCommand` read its port name with an operator-precedence slip, so a port object always gave `None` and the command did nothing. It now takes the port's name.

Tests:
- `document.rs`: removing a port and undoing brings back the port, at the end, with its wire; adding one is undone by removing it.
- `tests/test_rust_undo_manager.py`: a removed port comes back with its trace on undo and goes again on redo; an added port is removed on undo and back on redo.

### R5d-6 (done): nodes are `AddNode` / `RemoveNode` ops, made engine-first

A canvas node used to be the origin of its engine node: attaching the Qt item created it. Undoing a delete through the document therefore needs the order reversed. The document makes the engine node, and the canvas builds a Qt node that *binds* to it. That reversal is what a second front end needs too.

- **Making a node.** On undo of a delete or redo of an add, the document's `AddNode` builds the engine node through the canvas factory (`CanvasEngine.factory`). The factory returns a `PendingKernel`, which holds the node's own saved state and computes nothing; the node is opaque until bound. Nothing Python- or Qt-side runs under the engine lock. The engine announces it (`Event::NodeAdded`, before its title and state). The canvas then builds the Qt node from its class, gives it the uid, restores its state and adds it. Attaching finds the waiting engine node by uid and binds to it (`Engine.find_uid`, `set_python_kernel`): the node keeps its id, wires and parameters, and its kernel becomes the view's. Bringing nodes back runs inside a restore batch, as `RemoveNodesCommand.undo` did.
- **Removing a node.** Before applying a `RemoveNode`, the canvas puts what the document's snapshot needs where the engine can read it without calling into the node: the node's state on its kernel (`CanvasKernel.cached_state`), its layout (`set_meta_quiet`) and its title. The document snapshots, removes the engine node and announces it (`Event::NodeRemoved(uid)`). The canvas then drops the Qt node, and unlinking tolerates an engine node that is already gone.
- **Recording.** Adding (`AddNodeCommand`, a compound of them for duplicates) and deleting (`RemoveNodesCommand`) already happened when they are recorded, and the commands carry everything: class, the node's state, uid, position and, for a delete, its connections. So both directions are recorded as they are with `history.record(forward, inverse)`, with nothing to rewind. The inverse of a delete is the `AddNode` ops followed by `Connect` ops for its wires.
- **Views.** The stack shows these changes as `AddNodeCommand` / `RemoveNodesCommand`, marked `_native`.

Tests:
- `document.rs`: node ops announce the node before its title, and name a removed node by uid.
- `tests/test_rust_undo_manager.py`:
    - a spawned node is an `AddNode` change; undo removes the canvas node and its engine node; redo brings it back at its position, bound to the engine node the document made, not opaque, and evaluating;
    - deleted nodes and their wires come back on undo (the node, its engine wire, its trace and its value), go on redo, and come back again.

### Target architecture (where R5–R10 lead)

| Layer | What it is |
| --- | --- |
| `weave-core` (Rust) | Engine, document and history, bindings, node registry, control schemas (R7). No Qt, no Python. |
| Node providers | Native Rust nodes; plugin nodes as WebAssembly components (a WIT "weave-node" world: spec, compute, state; hot reload swaps the kernel of every live node of the class, keeping wires, parameters and history); Python nodes through an embedded interpreter (`PyKernel` today; reload by re-import and kernel rebind). All register the same kind of node definition. |
| Front ends | The Qt canvas, and a GPUI window (R10). Thin views that issue document ops and follow engine and document events. R5d-6 makes node creation engine-first, so a view binds to nodes rather than creating them. |
| Control API | A local tool API (MCP or JSON-RPC) over document ops and queries, so an agent harness (Silk) edits the graph through the same undoable ops as a person. |
| Linters | One linter over declarations (node definitions and control schemas), whatever language a node is written in. `weave_lint`'s rules move onto the schema; Rust code patterns can get a clippy-style lint pass. |

What stays tied to Qt until R7: Python nodes that build Qt widgets or pass Qt types between nodes. Control schemas replace node widgets with declared controls. Watch points: GPUI is pre-1.0, with breaking changes and documented support for macOS and Linux. Data crossing a WebAssembly boundary is copied, so large arrays need shared buffers or handles.

### R5e (done): panel mirrors are bindings surfaces

Manifest step P0.

On a canvas on the engine (both flags on), a node panel's mirrors render one surface of `weave_core::bindings`, the surface a GPUI view or a control-API client would open. The core decides what each surface shows; the panel renders the core's events. Elsewhere — either flag off, or a node the engine does not hold — the panel keeps its direct path to the node's `WidgetCore`, unchanged.

- **Core: host-recorded writes.** The canvas undo manager owns the recording rules of widget edits: `coalesce_undo` callbacks, baselines, and the restore and quiescence guards (R5d-2). So a canvas write is split in three:
  - `Bindings::admit` refuses an edit of a display, an output or a disabled control. It reports whether the engine holds the parameter; one it doesn't hold, such as a shared-model table, is the host's to apply.
  - The host applies the edit to the node's widget, so it is recorded as for an edit in the node body: a `SetParam` op where the engine holds the parameter.
  - `Bindings::wrote` shows the edit on every other surface, never the writer.

  `Bindings::write` is the same refusals and fan-out, with recording by the document; it is for a front end with no recorder of its own.
- **Core: host changes.**
  - `Bindings::show` carries a value the host changed (the node's own write, an undo the canvas ran) to every surface. Nothing is sent if the surfaces were already shown that value.
  - `push_display` and `push_stream` carry the node's displays and streamed previews.
  - `ui` reads a control's flags.
- **Bindings over the canvas document.** The `weave_rs.Bindings` calls take either a `Document` or the canvas history made with `History.on_engine`. `refresh(doc, engine_events=False)` leaves the engine's recorded events alone, because `CanvasEngine.pump` drains those.
- **The canvas host** (`weave/canvas/rust_bindings.py`, `CanvasBindings`, one per canvas):
  - **Opening a surface.** It opens a panel's surface. Before that it syncs the node's parameters, so the core knows the roles, and seeds visibility and enabled flags from the node's widgets.
  - **Feeding the core.** It feeds the node's own changes into the core once per node, however many panels show it:
    - values: `value_changed`, `port_value_written`;
    - flags: `port_enabled_changed`, `widget_visibility_changed`;
    - `widget_display_pushed` and `node_streamed`;
    - reshapes (registered, unregistered, `structure_changed`), which become a `Rebuild`.
  - **Presses.** A press forwarded by the core runs on the node's widget, through the contract's invoker.
- **The panel.**
  - **Edits.** `MirrorManagerMixin._write_from_mirror` admits, applies, then reports each edit. A refused edit puts the mirror back to the node's value.
  - **Rendering.** `_on_surface_event` renders value, display, stream, ui, rebuild and closed events:
    - a rebuild drops the mirrors whose control went, then runs the coalesced reconcile pass;
    - visibility uses the reconciler's no-flash rule.
  - **Presses.** A mirror button calls `surface.invoke`. If the surface has gone since the button was wired, the press runs on the node directly.
  - **Signals.** `NodeBindingMixin` connects the `WidgetCore` signals only when there is no surface, and disconnects only what it connected.
- **`MirrorContract`.** The plan said the contract would keep only `clone` and view state. Removing fields would break about 20 widget contracts and the `weave_lint` rules that read them. So no field is removed, and a contract now decides only how the Qt view builds and talks to its own widget:
  - `clone`;
  - `read_value`, `write_value` and `value_signal`;
  - which signal is a press, and how a press runs (`action_signal` and `action_invoker`; `action_invoker_for` resolves the default);
  - the view-state parts: `shared_model`, `sync_selection`, `view_state_sync` and `display_properties`.

  Where a value goes is the core's. `wire_action_proxy` takes a `forward` hook for the surface.
- **Still on the host.**
  - Shared-model views (tables, trees) share the node's Qt model, with selection and view-state sync, until table and plot controls exist (R7 / P9).
  - A write made by another front end through `Bindings.write` changes the engine parameter. The Qt canvas shows it once it pumps engine events outside undo; that arrives with the control API (P3).

Tests:
- `bindings.rs`:
  - a host-recorded write is admitted, fanned out to the other surfaces and not recorded by the core;
  - the host's echo of it is not sent again;
  - a disabled control is refused;
  - host values, displays and streams reach every surface.
- `tests/test_panel_surfaces.py`:
  - a panel on an engine canvas renders a surface and does not wire the `WidgetCore` itself;
  - a mirror edit is a `SetParam` change, and undo reaches the mirror through the core;
  - an edit in one panel shows in a second panel before the node's own deferred signal;
  - the node's own write reaches every panel;
  - a disabled control refuses the edit, and the mirror reverts with no undo entry;
  - a late control appears through a rebuild and goes again;
  - closing the last panel stops watching the node;
  - a mirror press runs on the node's button through the core, and a disabled button refuses it;
  - without an engine canvas the panel follows the node directly.

**Acceptance for R5 as a whole:**
- the existing canvas and undo tests pass with the flags on (R5a, R5b, R5c-1 to R5c-6a, R5d-1 to R5d-6, R5e: met; the full suite is at its baseline in the 00, 01 and 11 flag combinations, 2026-10-18);
- `_audit_fence_holders` is not used under the flag: `RustUndoManager` reclaims exactly (R5c-4, met). The fence budget is kept as a progress budget with a hard limit, not as a breaker that resets the fence.

## C1 (done): sessions save and restore from the document (R8)

Manifest step C1. On a canvas on the engine (both flags on), a session is the document's own file. It is written and read by `weave_core::document::persist`.

**The format** is `weave-document-1`. It keeps the layout of the canvas graph file, so every reader of canvas files reads it, including older Weave builds, tools and scripts:
- **Nodes.** Every node in engine order. Each entry is the node's record (its kernel state). For a Qt canvas node that is the record `GraphSerializer` has always written: class, suite, version, `get_state()`.
  - Beside the record, a `"document"` part holds the document's own fields: uid, class, title, state, layout (`pos`, `size`, `minimized`, `color`), ports and parameters.
  - A node with no record is written as `{"id", "class", "document"}` with `"recorded": false`.
  - A parameter with no JSON form is left to the record. With no record it is an error, not a silent loss.
- **Wires**, sorted, as the canvas `connections`.
- **Sections**: the host's own top-level keys. The canvas keeps `meta`, `canvas`, `view`, `groups` and `panels`, as before. `format`, `nodes` and `connections` are reserved.
- **No timestamp.**

A first version kept the document's fields separate from the canvas file's keys, and 29 existing tests that read saved files failed under 11. That is the same break every outside reader would have hit, so the format took the canvas layout instead.

`persist::to_text` is the one text form. Saving a loaded session gives the same bytes.

- **Loading is engine-first, as undo of a delete (R5d-6).**
  - The document builds every engine node through the factory, with its saved ports, parameters, record, state and layout. Then it makes the wires, and clears the history and marks it clean.
  - The canvas then runs its own loader on the records: migrations, ghosts, degraded nodes and the load report, unchanged. Each Qt node binds to its engine node by uid.
  - An engine node no canvas node bound to is removed. Wires the engine could not make are reported, in `LoadReport.document`.
- **Placeholders.** A class the factory cannot build becomes an opaque placeholder with the saved ports, so its wires survive.
  - The document keeps its saved entry and writes it back as it came. Only the position (the user may move it) and the record (when a ghost has bound it) are current.
  - The canvas shows it as a ghost. A missing plugin no longer costs a re-save anything. P2's ghost reconciliation builds on this.
- **Any flags.**
  - `document_session.to_graph` reads a document file as a canvas graph, so a canvas without the engine opens it. It saves back in the canvas format.
  - A canvas holding a node the engine does not hold keeps the canvas format.
  - A file another front end wrote, with no canvas records, opens on a canvas from the document's own fields.
- **Headless.** `RustDocument.save` / `load` (and `save_file` / `load_file`) give the same files without Qt.
- **Header colours (R5d-7).**
  - `NodeMeta` gains `color`, a palette position.
  - `Op::SetColor` sets it. `SetMeta` and quiet layout writes keep the colour the node has, so no layout op can clear it.
  - `NodePropertyCommand(..., "set_header_color_by_index")` is recorded as `SetColor` ops. Undo and redo recolour the node through `CanvasEngine.show_color`, and the stack shows it as the command it replaced.
- **One uid form.** The core's `new_uid` makes RFC 4122 version-4 UUIDs in their usual text form, the form the Qt canvas stores (`uuid.UUID`). A node keeps its uid across hosts and files.
- **Generation and autosave.**
  - The revision is a depth: undo lowers it and a merge keeps it, so two different states can share one. `History::generation` goes up on every change of content (commit, merge, undo, redo) and never back, not even across `clear`.
  - `SessionAutosave` writes each generation once. A write that falls due for the state already on disk is skipped.
  - The Python manager has the same counter.
- **Fixed on the way.**
  - **The lost clean state.** Save, undo, then make a different edit: the revision matched the save again, and the session claimed to match its file. A push that discards the redo branch holding the clean state now marks the session dirty. Fixed in both managers.
  - **Grouped members' sizes.** A member reloaded into a group lost its size: the load laid it out again before the group adopted it, so it saved its header height. A member now keeps its own size while grouped (`Node.saved_size`). The group restore hands each member its saved size, and ungrouping applies it.
  - **Ghost sizes.** An untouched ghost wrote its own smaller layout over the saved size. It now writes the saved size until the user resizes it.
- **Not changed.**
  - After a reload, ungrouping still fits a member to its content. That is what it did before.
  - Opening a canvas file headless hands the canvas record to a definition kernel as its state. Reconciling records across hosts is P2's.

Tests:
- `document/persist.rs`:
  - save, load, save gives the same bytes, and the loaded graph evaluates;
  - a placeholder writes its entry back unchanged, keeping a move;
  - a refused load leaves the engine as it was;
  - colour has its own op, and layout ops keep it.
- `history.rs`: a different edit after undoing past the save is dirty, and the generation names each state.
- `tests/test_document_session.py`:
  - a grouped, coloured, edited session is byte-stable through the canvas, and each Qt node binds to the document's engine node;
  - a missing class is a placeholder written back unchanged;
  - a canvas without the engine opens a document file;
  - a node the engine does not hold keeps the canvas format;
  - a document file with no canvas records opens on a canvas;
  - a header colour is a `SetColor` change;
  - the dirty flag in both managers;
  - autosave writes each state once.

## C2 (done): the engine hosts groups, actions, `on_finished` and process execution (R9)

Manifest step C2, in three commits. What a node's main-thread hooks, a group and a worker process did through Qt objects, the engine and the document now do, so a host with no Qt (`RustGraph`, `RustDocument`, a GPUI view, the control API of P3) has them.

### C2a: actions and `on_finished` on the engine

- **Actions are parameters.** An `Action` control is a parameter with the new role `ACTION`:
  - its value is the button's text;
  - it is never an input and never saved;
  - its enabled flag starts as declared (`Action(..., enabled=False)`).

  Every parameter gains an enabled flag (`Engine::set_enabled`, `ParamSpec.enabled`).
- **Hooks.** A kernel can hand out `Hooks`: `on_action(name, ui)` and `on_finished(ui)`.
  - The engine asks once, when the kernel joins a node, and keeps the handle on the node. So a button works while a job holds the kernel: a countdown's Pause while it runs.
  - Python kernels have hooks when the object has `on_action` or `on_finished`. `RustGraph`'s definition kernel maps them to the definition's `on_click` handlers and `on_finished`. Only a definition that overrides `on_finished` pays for a call after every evaluation.
- **`Ui` is the `NodeUI` a hook gets.** It holds what the node shows when the hook starts (control values, cached outputs) and records what the hook asks. It never calls the engine, so a hook runs under the engine lock or while the kernel is out. `Engine::apply_ui` then applies the record in order:
  - `display` shows a value;
  - `set` is an edit of the control and dirties the node;
  - `set_enabled` and `set_label` change the control (`Event::Ui`);
  - `set_busy` sets the activity indicator (`Event::Activity`);
  - `execute` runs the node now. On a host-driven engine it asks the host instead (`Event::Execute`). From inside `on_finished` it only marks the node dirty, as Python's evaluation guard turns the nested run away.
- **Pressing.** `Engine::press(id, name)` runs the handler and applies what it asked.
  - A disabled action is refused.
  - A handler that raises fails the press, after what it asked first is applied, as in Python. `weave_rs` re-raises the handler's own exception.
- **`on_finished`** runs after a successful evaluation, while the node still counts as computing.
  - A hook that raises fails the evaluation: error state, cache kept but invalid. Downstream is still woken, as an exception in `on_evaluate_finished` does in Python.
- **An edit during a job.** An edit, a button or an upstream change that reaches a node while its job runs now keeps the node dirty after the job finishes, since the result is already stale. Before, `finish` cleared the flag. This applies only when the engine is not host-driven: the canvas keeps its own flags.
- **The document.** `Document::press` records the handler's control edits (`ui.set`) as one undo step named after the button (`Press 'Start'`). Displays, flags, labels, the indicator and runs are not recorded.
- **Bindings.**
  - `Bindings::press` runs a press for a front end with no runner of its own.
  - Surfaces start from the engine's enabled flags and follow `Event::Ui`. An action's label is its value, so a relabel reaches every surface as a value.
  - An action is read-only to `admit`.
- **Python.**
  - `RustNode.click`, `labels`, `is_enabled` and `busy`; `RustDocument.press`; `Surface.press`.
  - `weave_rs.NodeUI`; `Engine.press`, `actions`, `is_enabled`, `set_enabled` and `activity`; `Document.press`; `Bindings.press`.
  - Parameter tuples take a fifth item, `enabled`.
- **The canvas** still runs its own handlers and `on_finished` on its Qt nodes. Its kernels are views (`CanvasKernel`) and have no hooks, so nothing runs twice.

Deliberate differences from the Python headless host:
- a press of a disabled button is refused (`SpecHeadlessNode.click` does not check);
- `ui.get(action)` returns the button's text (Python: `None`);
- a press's `ui.set` is an undo step in the document. On the canvas it is a programmatic write, which records nothing, although the `NodeUI` contract says "undoable".

### C2b: groups in the document

- **A group is document state.** `Group` holds the canvas's `GroupSpec` as JSON (title, position, pane layout, exposed ports). The document reads `uuid` and `members` and keeps the rest as given.
  - `Op::AddGroup` and `Op::RemoveGroup` have inverses. Members must exist and be in at most one group.
  - `Document::group_nodes` and `ungroup` are layout-only steps: no evaluation waits on them.
  - `remove_nodes` dissolves a removed member's group in the same step, as the canvas does. A bare `RemoveNode` of a grouped member is refused.
  - `Event::Group(uid)` tells a host.
- **Sessions.** The document writes and reads the canvas file's `groups` key, which is now reserved, in the order the groups were made. Saves are byte-stable. A group whose members did not all load is dropped and reported (`Loaded.dropped_groups`).
- **The canvas on the engine.**
  - `GroupNodesCommand` and `UngroupCommand` are recorded as `AddGroup` / `RemoveGroup` ops: the document is put back to before the change, and the op records it.
  - Undo and redo go through the document. The canvas builds or dissolves the group node (`_show_group`, what the commands' `undo` / `redo` did).
  - The stack shows the commands the ops replaced.
  - A save first tells the document every group the canvas shows, as it looks now. That covers moves and resizes, which stay canvas commands, and groups an older file brought in.
- **Headless.** `RustDocument.group(uids)` lays a group out as the canvas would (`weave.group.model.build_spec`, from the document's layout and the engine's ports and wires). `group_spec`, `ungroup`, `groups` and `group_of` complete it.
- **Not changed.** Moving or resizing a group is still a canvas command. A redo of a grouping rebuilds the group as it was made, not as it was when undone: the moves made in between are undone first, so the two agree.

### C2c: process execution without Qt

- **`weave.engine.process_pool`** holds the worker pool, its IPC manager and the task helpers (`emit_intermediate`, `report_progress`, `is_cancelled_from_inputs`). They moved out of the Qt bridge, which re-exports them, so there is one pool. New:
  - `run_in_process` ships one computation, polls it, hands each preview frame to the caller, passes a cancel on, and returns the result or re-raises the worker's exception. It uses no `QRunnable`.
  - `definition_compute` runs a definition's `compute` on a fresh instance in the worker. Its context's `display`, `stream` and `progress` calls become preview frames.
- **`Execution.PROCESS` and `PROCESS_MANUAL`.** A definition can compute in a worker process. Its inputs and outputs must pickle, and its compute keeps no state on `self` between runs. Its buttons and `on_finished` run in the host's process.
  - **On the canvas** it is a multiprocess node (`SpecProcessNode`); displays come back as frames.
  - **On `RustGraph` and `RustDocument`** a `_ProcessKernel` waits on the worker without holding the GIL. Process nodes of one level overlap under `run_parallel`, and an engine cancel reaches the worker.
- `weave.engine.process_pool` and `rust_backend` import no Qt.

**Gate.** Groups, `Action` controls, `on_finished` and process execution are hosted by the engine and document: met. "`RustGraph` refuses nothing a canvas can build": met but for dynamic definitions (`structure_keys`), which `RustGraph.add` still refused. Hosting them was R6, the manifest's P1, whose gate names the same test (met with P1a, below). Hand-written Qt node classes (`Node` subclasses with their own widgets) are not definitions. They stay the canvas's until control schemas replace their widgets (R7).

Tests:
- `tests/hooks.rs` (9):
  - a press applies what the handler asked, in order;
  - disabled and unknown actions are refused, and a raising handler keeps its effects;
  - a button works while a job holds the kernel, and the edit keeps the node dirty;
  - `on_finished` runs after a success only; a raising one fails the evaluation; a nested `execute` only dirties;
  - a host-driven engine gets `Event::Execute`;
  - a document press is one undo step;
  - surfaces press through the engine and follow its flags.
- `document.rs` and `persist.rs` (3):
  - groups are ops with undo;
  - removing a member dissolves its group in one step;
  - groups save and load, byte-stable, and a broken group is dropped.
- `tests/test_engine_hooks.py` (9):
  - the same script of presses and runs gives the same values, displays, labels, enabled flags, indicator, outputs and compute count on `RustGraph` as on the Python headless host, for a counter using every `NodeUI` call and for the bundled countdown timer;
  - the engine rules above;
  - a document press is one undo step;
  - a surface press follows the handler;
  - buttons are not saved.
- `tests/test_document_groups.py` (6):
  - a headless group is laid out as the canvas would, undoes, keeps one group per node, and saves and loads;
  - on an engine canvas, grouping, ungrouping and deleting a group go through the document;
  - a saved session has the groups as they look.
- `tests/test_process_execution.py` (9):
  - results, previews, errors, cancel and overlap on the engine;
  - undo of a delete brings back a process node;
  - the canvas node computes in a worker;
  - the pool imports no Qt and is the canvas bridge's pool.

## P1 (done): declarations, dynamic definitions, lint tier 1

Manifest step P1, in three parts: P1a hosts dynamic definitions on the engine (R6); P1b is the node declaration with its control schema, and the Qt form built from it (R7, schema half); P1c is `weave-lint` tier 1.

### P1a (done): dynamic definitions on the engine (R6)

A definition whose ports and controls depend on its state (`structure_keys`, `weave.spec.structure`) now runs on `RustGraph` and `RustDocument`, with no Qt. The rules are the canvas host's (`spec_host._apply_layout`), and *when* to reshape and *how* are the engine's. The definition only says what shape its facts call for.

- **Declaration.** A `NodeSpec` names its `structure_keys` and the `facts` its ports and parameters were built for.
- **Hooks.** A kernel's `Hooks` gain `facts(values)` and `shape(facts)`. `shape` returns the node's whole `Shape`: every port and parameter, static and dynamic, in order.
  - Python: `_DefinitionKernel.facts` and `.shape` call the `StructureTracker` both Python hosts use. So facts are normalised to JSON, and every shape is validated (`SpecError` for a contradiction) in one place.
- **When the engine reshapes** (`Engine::reshape`):
  - **An edit of a structure key.** If the new shape cannot be built, the edit is undone and the error returned (`EngineError::Hook`; `weave_rs` re-raises the definition's own `SpecError` or `FactsError`).
  - **After a successful run**, from the gathered values of the keys (an upstream value for a connected key), before `on_finished`. A shape that cannot be built fails the evaluation, as a raising hook does.
  - **Unplugging a key's wire,** by the user or by another node's reshape. This hands the shape back to the control of that name at once.

  The effective values follow `StructureTracker.effective_values`: a key that is a bare input with nothing gathered yet keeps the node's shape. Unchanged facts change nothing.
- **Applying a shape** (`apply_shape`). What survives by name is kept: a port's wires, a retyped port's wires that its new type can carry, a parameter's value and enabled flag (it takes the new declaration: range, default, role). What goes is **parked**: a removed port's wires, a removed control's saved value, a wire a retype cannot carry. It comes back when a later shape brings its name back, if the other end still exists, the input is free and the types fit. A wire whose other end was rewired meanwhile is dropped.
  - Values of outputs that went leave the cache.
  - Inputs that lost their source are dirtied and announced (`Event::Wire`).
  - The node emits `Event::Ports` and the new `Event::Shape`.
- **Restoring a shape.** `Engine::restore_shape(facts)` builds the shape of saved facts outright, parking nothing. A node whose host builds its shape itself (a canvas view) only keeps the facts.
- **Document.**
  - A `SetParam` of a structure key is the whole undo step. Its undo reshapes back, and the parked wires and values return. Nothing else is recorded.
  - `NodeSnapshot` carries the facts, so an undone delete comes back in its shape before its values are put back.
  - **Sessions.** The document part of a node entry gains `"facts"` for a dynamic node. A load restores the shape from them first, so the saved ports, values and wires land. A static node writes no facts, so files without dynamic nodes are unchanged.
- **Bindings.** On `Event::Shape` every surface of the node rebuilds (`structure_changed`). New controls start from the engine's flags. `RustBindings` turns on the engine's event recording.
- **Python.**
  - `RustGraph.add` and `RustDocument.register` accept dynamic definitions.
  - `RustNode.facts`, `parked_wires`, `layout` (the shape the kernel last built), `inputs`, `outputs` and `params`; `RustDocument.facts`, `inputs` and `outputs`.
  - `RustGraph.save` writes `state["structure"] = {"facts": ...}`, as the Python headless host does. `RustGraph.load` restores the shape from saved facts, a hand-written class's legacy keys, or the saved values (`StructureTracker.saved_facts`), so files move between the two hosts.
  - `weave_rs`: `Engine.add_python_node(..., structure_keys=, facts=)`, `structure_keys`, `is_dynamic`, `facts`, `set_facts_quiet`, `reshape`, `restore_shape` and `parked_wires`; the `"shape"` event kind; a factory recipe of seven items for a dynamic node.
- **The canvas** keeps reshaping its own widgets (the host-driven engine follows its ports, as before). Before a save it tells the engine each dynamic node's facts (`set_facts_quiet`). So a session the canvas writes opens headless in its shape, and a headless one opens on the canvas.
- **Fixed on the way.** C2's rerun rule fired during a node's own gather: upstream evaluated by `evaluate` or `prepare` dirtied the node on its way out, so the node stayed dirty after its run, and the next request ran it again. The flag is now reset once the inputs are gathered (`prepare_in`, `prepare_host`).

Deliberate differences from the Python headless host. In each the engine does what the canvas does:
- What a shape takes away is parked and comes back. The Python headless host drops it and records `dropped_connections`.
- A structure-key edit whose shape cannot be built is undone. Python keeps the new value and the old shape.
- Unplugging a key reshapes at once. Python waits for the next run.

Tests:
- `tests/structure.rs` (9):
  - an edit reshapes, and unchanged facts do not;
  - parking and unparking of wires and values, and a rewired input left alone;
  - upstream drives the shape, and unplugging hands it back;
  - a shape that cannot be built keeps the node;
  - a retype parks the wire it cannot carry and brings it back;
  - document undo restores ports, wires and values;
  - an undone delete and a session keep the shape, byte-stable;
  - surfaces rebuild;
  - a reshape that cuts another node's key reshapes that node.
- `tests/engine.rs`: evaluating a node whose gather runs upstream leaves it clean.
- `tests/test_spec_dynamic.py` gains 26 engine twins of its headless cases:
  - the hand-written baselines for the multi outputs, paths, type adapter and slicer;
  - the slicer's controls reach compute;
  - upstream drives the shape;
  - parking, and files that move between the engine and the Python headless host;
  - contradictory shapes and non-JSON facts are refused;
  - out-of-range counts are clamped;
  - one script gives the same shapes and values on both hosts;
  - the canvas undo test on the document;
  - reshaping without Qt.
- `tests/test_document_session.py`: a canvas session's dynamic node opens headless in its shape, and back.

**R6 gate: met.** `tests/test_spec_dynamic.py` passes on the engine (its headless cases have engine twins), and `RustGraph.add()` accepts dynamic definitions. With it the C2 gate's last clause, "`RustGraph` refuses nothing a canvas can build", is met for definitions. The full suite is at its C2 baseline in 00, 01 and 11 (18 failed, 1390 passed, 13 skipped, 22 errors; the failures are the same tests).

### P1b (done): the node declaration and its control schema (R7, schema half)

A **declaration** is what a node is, as data: what the core, the palette, the linter and an agent read without running any of its code. Its format is `weave-declaration-1`, the same for every language. `weave_core::declaration` holds its Rust types.

```json
{"format": "weave-declaration-1", "kind": "MultiIntOutputNode", "module": "weave.library.multi_output",
 "language": "python", "provider": "python", "source": "definition",
 "meta": {"name": "Multi Int", "class": "Basic", "subclass": "MultiOutput", "description": "…",
          "tags": […], "icon": "…", "title": "…", "version": null, "supersedes": []},
 "execution": "active",
 "inputs": [{"name": "count", "datatype": "int", "description": ""}], "outputs": [],
 "controls": [{"kind": "int", "name": "count", "label": "Count", "role": "BIDIRECTIONAL",
               "datatype": "int", "persisted": true, "default": 2, "minimum": 1, "maximum": 32,
               "step": 1, "suffix": "", "debounce_ms": 0},
              {"kind": "separator"}, {"kind": "dynamic"}],
 "structure": {"keys": ["count"], "dynamic": true},
 "capabilities": [], "examples": [], "native_kernel": null,
 "state": {"api": 1, "signature": "sha256:…"}}
```

- **The control schema** is the `controls` list, in form order. Each row holds:
  - its kind: `float`, `int`, `bool`, `choice`, `text`, `display`, `progress`, `action`, the layout rows `separator`, `heading` and `dynamic`, and `widget` (see probes, below);
  - name, caption, description and role;
  - value type and whether it is saved;
  - default, range, step, decimals and suffix;
  - options, as label and value (`option_pairs` says whether an option is stored as its value or as its text);
  - placeholder, debounce, the `show_when` rule (`{"control", "values"}`), and an action's handler and enabled flag.
- **Who emits one.**
  - `weave.spec.declaration.declare(defn)` gives a `NodeDef`'s declaration, with no Qt.
  - `probe(cls)` gives a hand-written Qt node class's declaration, read from a live instance: its ports, and one control per `WidgetCore` binding. The kind comes from the widget class, and the range and options from the widget. A widget with no declared kind is kind `widget` with its class name: a non-Qt front end cannot render it until it has a widget kind of its own (P9).
  - `Declaration::from_spec` gives a native kernel's declaration (`weave_rs.native_declarations()`).
  - `python -m weave.spec.declaration [--probe]` prints the declarations of every registered node.
- **The state signature** names the shape of what a node saves: its ports, its saved controls (name, kind and value type) and its structure keys. It is SHA-256 over sorted-key, space-free JSON, the same bytes in Python (`state_signature`) and Rust (`Declaration::signature`). Captions, defaults, ranges and layout are not part of it.
- **`spec_render` builds the Qt form from the schema.** Every widget is made from a schema row, never from the definition's dataclasses:
  - `render_controls(layout)` renders `form_schema(layout)`;
  - `render_schema(rows)` builds a form from rows alone;
  - `create_row_widget`, `bind_control`, `update_widget` and `row_caption` take a row (or a control, turned into its row first);
  - `visibility_rules` reads `show_when` from rows.

  The canvas host's incremental reshape uses the same functions, so a dynamic node's form after a reshape is the form of its new schema.
- **Fixed on the way.** Two bundled numpy nodes had no description (`NumpySignalGenerator(2D)Node`).

Tests (`tests/test_declarations.py`):
- a declaration holds the control schema, and the slicer's dynamic rows carry ranges sized to its data;
- every row of every definition, static and dynamic, is JSON, and a row rebuilt from its schema gives the same row;
- the Rust core computes the same signature as Python, and captions and defaults do not change it;
- for every converted definition, the Qt form a node gets equals the form built from its exported rows after a JSON round trip (widget classes, captions, ranges, options, values, bindings and visibility rules);
- a reshaped form is the form of its new schema.

### P1c (done): weave-lint tier 1

`crates/weave-lint` is the declaration lint, the first of the manifest's three tiers. It checks declarations only and never reads source, so it treats a node in any language the same way.

- **Findings.** Every tier writes the same record: rule, severity, plugin, node kind, location in the declaration, message and fix hint. `to_sarif` maps it to SARIF 2.1.0 for editors and CI.
- **Rules.**
  - format and kind (WL100–102);
  - names: unique, not shared between a control and an output, only value controls back an input, padded or non-identifier names (WL110–114);
  - control kinds; number ranges, steps and defaults; choices; `show_when`; actions without a handler; roles against the ports; default types; probed widgets with no kind (WL120–127);
  - port types: lower case, and registered when the registry is given (WL130);
  - dynamic structure (WL140), metadata (WL150), execution mode (WL160);
  - the state version, and a stale signature (WL170);
  - capabilities (WL180) and examples (WL190).
- **State manifests** (`node_state_manifest.json`, as Weave and Veil keep them).
  - `check_manifest` reports:
    - a recorded class that declares nothing (WL501);
    - what a class saves changed shape without a `node_state_api` bump (WL502, error);
    - a lowered or bumped state api (WL503);
    - a class whose shape is not recorded yet (WL504).
  - `update_manifest` records each declaration's signature as `declaration_signature`, beside the source linter's `signature`. The Python `weave_lint --write-state-manifest` now keeps that field.
  - Weave's manifest records the signatures of its 79 bundled classes.
- **CLI.** `weave-lint [--plugin NAME] [--types FILE|LIST] [--manifest FILE [--update-manifest]] [--format text|json|sarif] [--native] FILE...`. It exits 1 on an error finding and 2 on bad input.
- **pyo3.**
  - `weave_rs.lint`, `lint_sarif`, `declaration_signature`, `native_declarations` and `update_state_manifest`;
  - `weave.spec.declaration.lint(decls, plugin, known_types, manifest)`;
  - `python -m weave.spec.declaration --plugins DIR --suite NAME --lint [--manifest FILE]` lints a plugin set checked out beside Weave.

**The gate.**
- **Bundled nodes:** all 79 emit declarations that lint clean: no errors, no warnings. That is 13 definitions and 66 hand-written classes, probed. The notes left are the probed widgets with no declared kind (349, mostly sync buttons bound as values) and port names that are not identifiers (`NumpyRangeNDNode`'s `"Start 0"`).
- **Silk** (`dev_classifier`, 2770bcb): 20 nodes, clean.
- **Veil** (`dev`, 2008148): 22 nodes, clean.
- **Veil's state manifest:** checked. Its 22 classes all declare themselves, and none is lowered or missing. It records no declaration signatures yet, so the shape check starts once Veil records them (`--update-manifest`, in Veil's repository).

Tests:
- `weave-lint` unit tests (7):
  - a clean declaration has no findings;
  - schema, role, structure, type and signature errors are found;
  - a manifest catches a shape change without a bump, and accepts one with a bump;
  - native kernels have no errors;
  - SARIF output, and one kind once.
- `tests/cli.rs` (2): exit status, JSON and SARIF output, and checking and updating a manifest.
- `tests/test_declarations.py`:
  - every bundled node lints clean;
  - the lint catches contradictions, through `weave_rs`;
  - native kernels declare themselves;
  - the module prints the bundled declarations;
  - the bundled nodes match Weave's state manifest, and a rename without a bump is WL502.
- `tests/test_declarations_plugins.py`: Silk and Veil lint clean, each in its own process, against Veil's manifest. It finds the sets in `$WEAVE_PLUGIN_SOURCES` or the submodules, and is skipped without them.

**P1 gate: met.**
- `tests/test_spec_dynamic.py` passes on the engine, and `RustGraph.add()` accepts dynamic definitions (R6).
- Every converted `NodeDef` exports its control schema, and `spec_render` builds the Qt form from it (R7).
- Every bundled, Silk and Veil node emits a declaration that lints clean.
- Veil's state manifest is checked by `weave-lint`.

**Suites.**
- **11:** the full suite is at the C2 baseline, but for the intermittent `test_F3_focus_frames_the_whole_node_not_the_fragment_clicked`.
- **00 and 01:** the same, except two of the new declaration tests failed. Their fixture read every registered class, including nodes other tests register (`BulkAddOne`). It now reads the bundled suites' classes only, and the tests pass after the tests that register those nodes, in 00 and 01.
- **Counts:** 1,399 passed and 15 skipped; the two plugin tests skip without the Silk and Veil checkouts.

## P2: plugin sets, the contract table, Arrow values, native Veil

Manifest step P2, done after P3 (P3 needed only C2). A plugin set is a directory with a `weave-plugin.toml`; Silk and Veil are each one. Weave loads sets in the manifest's six steps, keeps a table of every contract revision it binds, carries arrays as Arrow, reopens documents whose plugin is missing with ghost nodes, and runs Veil's Solve as a native kernel on the `navette` crate.

### P2a (done): the contract table, manifests, capabilities, namespaces

- **`crates/weave-contracts`: the revision table.** Each contract's revisions are folders under `contracts/<contract>/<revision>/`, embedded in the crate:
  - `weave-node 1.0`: the WIT world (`types.wit`, `host.wit`, `node.wit`); its binders are the `Kernel` trait (native kernels and Python's `PyKernel`, where 1.0 *is* the trait) and the component world (P4);
  - `weave-control 1.0`: the method table, `methods.json`;
  - `weave-ops 1.0`: the op kinds, `kinds.json`;
  - `weave-plugin 1.0`: the manifest's JSON Schema.

  Each row has a status (draft, stable, retiring, retired), its binders and the SHA-256 of its files, recorded when it became stable. Tests hold the digests, parse the WIT with `wit-parser`, and (in `weave-control`) check that the live method table and op kinds still equal the frozen files, so a change is a new revision, not an edit. `bind(reference, policy)` decides whether `"weave-node 1.0"` binds: an unknown contract is `WL400`, a revision this Weave does not have `WL401` (naming the ones it does), a draft without `WEAVE_CONTRACT_DRAFTS=1` `WL402`, a retired one `WL403`, a retiring one binds with `WL404`. `weave.handshake` now reads the revision from the table.
- **`crates/weave-plugin`: the host.**
  - `manifest`: reads `weave-plugin.toml`. Unknown keys are warnings (`WL301`); a missing or ill-typed key, a bad id (lower-case dotted segments), a version that is not semver, a component outside the set's id, or a provider without its artefact key refuses the set (`WL300`–`WL310`).
  - `resolve`: steps 1 and the static half of 2. The Weave range (`WL305`), requirements with Cargo-style ranges, ordered requirements first, transitively refused when one is missing or refused (`WL306`), cycles (`WL307`), duplicate ids (`WL308`, every copy refused). Each component's contract binds; a provider or native crate this Weave lacks skips that component with a warning (`WL311`); artefact digests (`WL312`); type schemas read (`WL318`).
  - `capability`: what a set asks for (`fs`, `net`, `secrets` as lists, `threads`, `gpu`, `subprocess`, `control-api`, `ipc` as flags; `*` means any). `Grants` keeps a project's answers in `.weave/grants.json` (`weave-grants 1`); only what is new since the last answer is asked, and a refusal holds until it is revoked (`WL314`).
  - `namespace`: every kind belongs to one set (`veil:VeilSolveNode`; `weave` for the host's own). Graph files keep bare names, which stay unambiguous because a set that would register a name another set owns is refused (`WL316`); a flat registry would silently replace the other set's class.
  - `Host::load` runs steps 3 to 6 over a `Provider` and an `Asker`. Step 4 returns each component's declarations; the declaration lint runs on them (tier 1, the set's state manifest, kinds against the component's `nodes` list `WL317`, each node's capabilities within its set's `WL319`). An error refuses the set, and `Provider::discard` takes back every component that started; a warning loads it with a badge. `Report` says per set what loaded, what was skipped and why.
- **Python** (`weave_rs.PluginHost`, `weave/plugin`).
  - `weave_rs.PluginHost` runs the Rust host. Native components start in Rust, from the kernel crates compiled into `weave_rs`; other providers are a Python object with `instantiate`, `register`, `discard` and `reconcile`. Also `weave_rs.plugin_manifest`, `contract_table` and `contract_bind`.
  - `weave.plugin.PluginHost` is that object for Python components. A package imports as `weave.plugins.<package>` (the name the suite loader and saved graphs use) into a scratch registry; its own classes are declared (hand-written ones probed, in an offscreen `QApplication` if there is none), and reach `NODE_REGISTRY` only at step 5. Classes from Weave's own modules that the import pulls in (Silk imports `weave.library`) go to the registry as before and are not the set's. A refused set's modules are forgotten. The types a package registers are known to the lint from then on.
  - `python -m weave.plugin [ROOT...] [--plan] [--yes] [--project DIR] [--json]`. Roots default to `$WEAVE_PLUGIN_PATH`, the user plugin folder and `weave/plugins`; without `--yes` nothing new is granted.
- **Manifests.** Silk (branch `p2-plugin-manifest`) asks for any host, named credentials, its data folder and the project, processes, threads and the control API. Veil (branch `p2-plugin-manifest`) asks for its library and refractiveindex.info's database folders, refractiveindex.info and GitHub, and threads, and lists its ten port types and its state manifest. Both list their nodes.

**Tests.**
- `weave-contracts` (`tests/revisions.rs` and unit tests): frozen digests, WIT parses, binding rules.
- `weave-control` (`tests/contracts.rs`, 3): the live method table and op kinds are the frozen revisions; the handshake names the current one.
- `weave-plugin` (7 unit tests, `tests/host.rs` 8): requirements first and namespaced; a set failing late leaves nothing registered (host kind taken, lint error, a component that does not start, a requirement refused); capabilities asked once per project and a refusal holding; a node asking for more than its set; skipped components; contract gating; duplicates and cycles.
- `tests/test_plugin_host.py` (7): the same rules through Python with real packages (the registry and `sys.modules` unchanged after refusals, the host's class untouched), grants on disk and revoked, planning imports nothing, and **Silk (20 kinds) and Veil (22 kinds) load from their manifests**, each in its own process, with no finding above info.

### P2b (done): the Arrow value layer

- **`weave_core::array`.** `Value::Array` holds an `Array`: a dtype (`bool`, the eight integer types, `float32`, `float64`, `complex64`, `complex128`), a shape, and one buffer of elements in row-major order, with an optional Arrow validity bitmap over the first axis. The buffer is owned (64-byte aligned, as Arrow wants) or borrowed: a NumPy array's memory or an imported Arrow array's, kept alive by an owner for as long as any clone exists. Cloning is a reference-count bump. `as_slice::<f64>()` reads it in place; `to_json` writes NumPy's `tolist()`.
- **`weave_core::ffi`: the Arrow C Data Interface**, `ArrowSchema` and `ArrowArray` field for field, export and import without a copy.
  - One dimension is a primitive array.
  - More dimensions are the canonical `arrow.fixed_shape_tensor`, the first axis being the length (pyarrow's `FixedShapeTensorArray` reads and writes it the same way; its identity `permutation` is accepted, any other is refused as not C-contiguous).
  - **Complex numbers** travel as a trailing axis of two floats (real, imaginary) with `weave.dtype` in the field metadata. This differs from the manifest, which proposed a struct of real and imaginary parts: interleaved pairs are NumPy's, C99's and `num-complex`'s layout, so a complex array crosses without a copy, where a struct would need one (the manifest is updated). A reader that does not know the tag sees a float tensor whose last axis is (re, im); a pyarrow `Array` keeps no field metadata, so the tag survives the C interface and record batches, not a bare pyarrow array.
  - Booleans are bytes here and bits in Arrow, the one dtype packed and unpacked on the way. Nulls inside a tensor's elements are refused; nulls over rows travel.
- **Python: `weave_rs.Array`.** From NumPy through `__array_interface__`, borrowing the memory (a strided or misaligned view is copied once); to NumPy as a read-only view whose base keeps the array alive; to and from Arrow through the PyCapsule interface (`__arrow_c_array__`, `Array.from_arrow`), so pyarrow, polars or nanoarrow read Weave's memory and Weave reads theirs. That avoids `arrow-pyarrow`, whose pyo3 version would have to move with `weave_rs`'s (manifest risk table).
- **The engine.** Between Python nodes a NumPy array still rides as the same object (`Value::Opaque`). A native kernel reading it (`Value::native`, `as_array`) gets a borrowed `Value::Array`, and an array a native kernel returns reaches Python as a NumPy view of its memory. A one-element array still reads as a number, as Python's `float()` of it did.

**Tests.** `weave-core` unit tests (5): layout, alignment, dtype names, round trips through the C interface at the same address (vectors, tensors, complex, booleans, 0-d, empty), nulls, the tensor schema. `tests/test_arrays.py` (98): every dtype and shape in and out of NumPy at the same address; lifetimes either way; strided views; refusals; every dtype as a primitive pyarrow array and back at the same address; tensors both ways against pyarrow's own; complex; nulls and slices (a slice is an offset); Arrow memory outliving its producer.

### P2c (done): Veil's Solve as a native kernel on the navette crate

- **`plugins/veil-kernels`** (AGPL-3.0-only, `navette = "=0.7.27"` from crates.io, the pure engine crate without pyo3). `VeilSolve`, catalog kind `veil.solve`, makes the calls Veil's Python path makes through `navette-py`, on Weave values:
  1. the material shelf (ambient, substrate, each layer's material, later duplicates winning) is evaluated once on the grid, as `navette-py`'s provider snapshot does;
  2. the rows (half-spaces of zero thickness, the films with Veil's layer properties) become a `Structure`, refused on any validation issue (Veil's rule);
  3. it is expanded once and solved with `solve_arrays` for the family's request mask;
  4. the channels come back as `Value::Array`, `(wavelength,)` for one angle and `(angle, wavelength)` for several, complex amplitudes as `complex128`.

  Navette asserts some shapes rather than returning an error (a Table whose `n_data` and `k_data` grids differ); `solve_caught` turns such a panic into the solve's error, so a kernel never unwinds into the host. `NodeSpec` gained `about` (class, subclass, description, tags), which a native kernel's declaration carries to the palette and the lint.
- **`weave_rs`**: `--features veil-kernels` compiles the crate in; its kinds join the catalog and `native_crates` names it to the plugin host, which starts the `veil.kernels` component from it (and skips it with `WL311` in a build without it). `weave_rs.run_kernel(kind, inputs)` runs one native kernel on Python values (NumPy arrays read in place), with the GIL released, and returns NumPy arrays that are writable while Python holds the only reference. `weave_rs` now allocates with `mimalloc` (default feature), as `navette-py` does: Navette's expansion allocates on its hot path and ran 2.5 times slower on glibc's allocator.
- **Veil** (branch `p2-plugin-manifest`): `functions.solver.run_solve` takes the native kernel when it is compiled in (`native_solve()`); `VEIL_NATIVE=0` keeps the `navette-py` path. The canvas Solve node is unchanged and runs whichever is there. The manifest lists the native component (`veil.kernels`, `VeilSolve`).

**Tests.**
- `veil-kernels` (`tests/solve.rs`, 4): bare glass and a quarter-wave MgF2 coating reflect as Fresnel's formulas say, within 1e-12; every family over an angle sweep has the `(angle, wavelength)` shape and the amplitudes are complex; refusals; and a Veil graph (constants into `veil.solve`) built, evaluated and read through the control API on a `NativeSession`, with no Python in the process.
- `tests/test_veil_native.py` (47, against the Veil checkout): **the native solve is the Python solve within 1e-12 on every channel** for seven structures (bare, AR, an 8-layer stack, rough interfaces, absorbing films with Cauchy-Urbach, Drude and tabulated materials, a graded film, an incoherent interior film), six families, three coherence modes and three angle sets (378 comparisons; in practice the arrays are equal); the same refusals; a Navette panic is an error; native arrays are ordinary writable NumPy arrays; **the native path is faster per evaluation** (median of 40 interleaved runs on this two-core machine: 1.6x at 2 films x 101 wavelengths, 1.25x at 8 x 201, 1.3x at 24 x 201, 1.2x at 24 x 801); and a headless Weave in a child process where `import PySide6` fails builds and evaluates a Veil graph on `VeilSolve`.
- Veil's own suite gives the same results on both paths. Its failures here are optional modules this environment lacks (`polars`, `refractiveindex`), and `test_widgets_tables.py::test_model_drag_mime_roundtrip` crashes PySide6 with `weave_rs` not even importable, so it predates P2.

### P2d (done): reconcile, ghosts bound in place

C1 made a missing class survivable: a load builds a placeholder with the saved ports (so its wires survive) and writes its saved entry back as it came. P2d makes the plugin's arrival pay off, as load step 6.
- **`Engine::rebind(id, spec, kernel)`** binds a node to a kind in place: same id, uid, title and state; its ports and parameters become the spec's (kept ones keep their wires and values, as a reshape keeps them); it is no longer opaque and is dirty. `Event::Rebound` (`"rebound"` on the control API, structural for `weave-view`) tells a view to replace its ghost item.
- **`Document::reconcile`** binds every placeholder whose class the factory builds now. The spec keeps the ghost's ports the kind does not declare (a canvas node's view supplies those, as at load), and the node keeps its values and record as they are now, saved or edited since. The saved `facts` restore a dynamic node's shape. It is not an undo step: the document holds what it held, and the node only becomes computable. `Document::placeholders` lists the ghosts. Python: `Document.reconcile()` and `History.reconcile()` in `weave_rs`, and `RustDocument.placeholders()` and `RustDocument.reconcile(definitions)`.
- **`PluginHost.attach(target)`**: step 6 binds the ghosts of every attached open document or canvas (`weave.plugin.reconcile_targets`). A `RustDocument` registers the set's definitions and reconciles; a canvas runs its rehydration pass (`weave.canvas.rehydrate`, the one the hot loader uses). The report's `reconciled` counts them.

**Tests.** `weave-core` (`a_ghost_is_bound_in_place_when_its_plugin_loads`): on a factory that holds one class back, the ghost saves back byte for byte and is moved and edited; reconcile does nothing while the class is missing, then binds it as the same node with its wire, the edit and the move, emits `Rebound`, leaves the history alone, evaluates, saves as a node loaded with its plugin would, and undo still works across it. `tests/test_plugin_reconcile.py` (2): a session made in a process that has the set opens without it, the set's node a placeholder; it saves back byte for byte; `PluginHost` loads the set with the document attached and binds it; it computes, and the session then saves exactly as it was made. And two wired ghosts on a canvas become the set's classes, wire kept, when the set loads.

### P2 gate

- **Silk and Veil load from manifests**: met. Each loads from its own `weave-plugin.toml` with no finding above info (Silk 20 kinds; Veil 22, plus the native `VeilSolve` when compiled in).
- **A document whose plugin is missing reopens with ghost nodes and saves back unchanged**: met, headless and on the canvas, and loading the plugin later binds them in place.
- **Native Solve matches the Python path within 1e-12 and is faster per evaluation**: met. The arrays are equal over 378 comparisons, and native is 1.2 to 1.6 times faster at the sizes measured.

**Suites** (with the Silk and Veil checkouts in `$WEAVE_PLUGIN_SOURCES`, so the gate tests run):
- **11:** exactly at the P3 baseline, 18 failed, the same tests; 1,570 passed (156 new tests) and 13 skipped (the plugin tests now run).
- **00 and 01:** the same, plus the 26 empty-array cases of `test_numpy_in_and_out_without_a_copy`. Those ran before a fix to the test itself: an empty array is copied, not borrowed, so its view is writable by the rule P2c set. In 01 the intermittent F3 focus test passed.
- **Rust:** workspace clippy is clean and every test passes.

**Left for later steps.**
- The control API cannot load plugins yet. `plugins.load`, `plugins.list`, `document.reconcile` and `node.form` belong in a `weave-control 1.1`, which starts as a draft revision in the table.
- The canvas does not drive `PluginHost` yet: its suite menu still goes through the suite loader, which rehydrates on its own.
- A native library or child-process provider (P4).
- JSON Schemas for Veil's ten port types (`[types]` lists them with descriptions only).
- Veil's status calls and its `conventions` global, which the fit check lists.

## P3: the control API, and the ground for GPUI

Manifest step P3. A Weave is now driven from outside through one API, `weave-control 1.0`, built in Rust: JSON-RPC 2.0 over document ops, queries and events, an MCP adapter over the same methods, and stdio and TCP transports. Python only lends it a Weave to serve. The same API is what a GPUI front end reaches the graph through, so the groundwork for replacing Qt is here too: a toolkit-free view crate and a GPUI shell over it.

### P3a (done): the API in Rust

`crates/weave-control`.

- **Contract.** `weave.handshake` names the contract and revision (`weave-control`, `1.0`); a client asking for another major revision is refused (`REVISION`). `weave.methods` lists every method with its JSON Schema (`methods.rs`), and the op schema is `weave-ops 1` (13 op kinds, `ops.rs`).
- **Methods** (36, plus `events.subscribe` and `events.unsubscribe`, which a connection handles):
  - reading: `graph.describe`, `node.describe`, `graph.kinds` (declarations), `history.state`, `events.take`, `node.cached`;
  - editing: `graph.apply` (raw ops), `ops.normalize`, `node.add`, `node.remove`, `wire.connect` (`check_types`, `replace`), `wire.disconnect`, `param.set` (coalescing), `node.rename`, `node.set_state`, `node.move`, `node.resize`, `node.minimize`, `node.color`, `port.add`, `port.remove`, `group.create`, `group.remove`, `node.press`;
  - history: `history.undo`, `.redo`, `.begin`, `.end`, `.mark_clean`;
  - running: `graph.evaluate` (all or roots), `node.request`, `node.trigger`;
  - sessions: `session.save`, `session.load`.
- **One call, one undo step.** Every edit is one change on the document's history (the macro is closed after it), unless a client opened one with `history.begin`.
- **Errors** are JSON-RPC errors with Weave's codes: `DOCUMENT` -32000, `REFUSED` -32001, `NODE` -32002, `REVISION` -32003, `UNSUPPORTED` -32004, plus the JSON-RPC ones. Over MCP a refusal is a tool result with `isError`, which the model reads.
- **Events.** Engine and history events go into a log with sequence numbers. `events.take(since)` reads it and says when the log no longer reaches back that far (`dropped`); `events.subscribe` makes the server push `weave.events` notifications after each request.
- **Sessions.** The `Session` trait is what a host lends: `now` and `graph` (the document and engine, locked) are required; `begin`, `edit`, `undo`, `redo`, `press`, `evaluate`, `request`, `value_json`, `kinds`, `group_spec`, `settle`, `take_events`, `save` and `load` have defaults that work on the document alone. `NativeSession` serves the native kernels with no Python.
- **Transports.** `Server` reads and writes on threads of its own and queues requests: a GUI calls `poll()` from its timer, so the graph is only touched on its thread; a headless host blocks in `serve()`. `bin/weave-control` serves a native document over stdio or TCP, as JSON-RPC or MCP (`MCP_PROTOCOL` 2025-06-18; tool names are the method names with `_`).
- **Python** (`weave_rs.ControlServer`, `weave/control`): a server over a `RustDocument` or a history, whose host object supplies the hooks (`DocumentHost` for a headless document: its declarations, Python values as JSON, group layout); `LocalControl` in process; `ControlClient` over a child's stdio (`spawn`) or TCP (`connect`), importing neither Qt nor `weave_rs`. `weave-dev serve [--headless|--mcp] [--tcp ADDR] [--session FILE] [<set_dir>...]` is a headless Weave; in the Qt tree the same role was `weave.control`'s `serve` (`[--mcp] [--tcp ADDR] [--load MODULE]... [--bundled] [--session FILE]`), which set `WEAVE_HEADLESS=1` so definitions registered as themselves and no Qt was imported for them (`weave.spec.registration.headless`), and is on tag `legacy-qt-v0.1`.

### P3b (done): a canvas serves it

`weave/canvas/rust_control.py`. With `WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1` a canvas serves the same API (`serve_canvas(canvas)`), polled from a `QTimer`. Its `CanvasHost`:
- `begin`: before each request, widget values, ports and layout go into the engine and document, so a client reads what the scene shows;
- `edit`: a client's ops go through `RustUndoManager.apply_ops`, which applies them one by one (`History.apply_inverse`), makes the scene follow each (`_show_op`, shared with undo and redo), and records them as one change. The user undoes a client's edit with Ctrl+Z, and the client undoes the user's. An op that fails puts back the ones before it;
- `undo`, `redo`, `evaluate`, `request`: the canvas's own (a node's evaluation, a pull);
- `kinds`: every registered class's declaration; `save` and `load`: the document session, a load through the file commands;
- `take_events`: the canvas engine's listener (`CanvasEngine.listen`), which sees the events the scene consumes too.

### P3c (done): Silk's tools move onto it

On Silk branch `p3-control-seam`. `ControlSeam` (`functions/control_seam.py`) is the graph tools' seam over the control API: each of the eight ops becomes control-API calls, and the answers come back in the shapes `CanvasAuthor` returns, so the tools cannot tell which seam they talk to. The rules above the seam are unchanged. Two tools join them on both seams: `evaluate_graph` and `read_output`, neither of which touches the agent's own execution path.

### The GPUI groundwork (done)

- **`crates/weave-view`**: everything a Weave window shows that is not pixels, over the control API alone.
  - `client`: `Local` (a native document in process) and `LineClient` (TCP or a child's stdio, with pushed events).
  - `graph`: `GraphModel`, read with `graph.describe` and kept current from the event log; each event names what it made stale, and only that is read back (one node, or the graph when the structure or the layout changed).
  - `geometry`: node boxes, port spots, wire curves, hit testing, and the viewport (pan, zoom about a point, fit).
  - `canvas`: `CanvasView`, selection and gestures (drag, wire port to port, rubber band, pan, zoom). A finished gesture is one call: a drag is one `node.move`, a wire one `wire.connect`.
  - `form`: a node's form from its declaration's control rows, field for field what `spec_render` builds in Qt (range, step, decimals, items, caption, tooltip, initial value with Qt's clamping and rounding, `show_when` visibility). This is R7's non-Qt renderer, minus the pixels. A probed widget with no declared kind is shown by name and not edited.
  - `group`: a new group's spec, as `weave.group.model.build_spec` makes it (the guillotine layout, pane sizes with Python's rounding, title, offsets, exposed ports).
- **`apps/weave-gpui`**: a GPUI 0.2.2 shell, a workspace of its own (GPUI needs system libraries the core does not; `vendor-xattr` patches one dependency for current libc). `WeaveWindow` paints `weave-view`: toolbar (undo, redo, evaluate, fit), the canvas (groups, wires as paths, nodes, ports) and an inspector rendering the selected node's form; input goes to `CanvasView`. `weave-gpui [--connect HOST:PORT] [--session FILE]` runs on a native document or on any Weave serving TCP: a headless Python one, or a Qt canvas.

### Tests

- `weave-control` (`tests/control.rs`, 9): build, evaluate and read; one undo step per call and macros; the op schema round trip; refusals; sessions and events; JSON-RPC framing; MCP tools; TCP clients and subscribers; the binary over stdio and MCP.
- `tests/test_control_api.py` (10): a headless document in process; refusal codes; declarations and values as JSON; a session saved and loaded through the API; a child serving stdio that never imports Qt (a `PySide6` that refuses to load is on its path); a child serving TCP to two clients and MCP; on a canvas, a client's edits shown in the scene and undone by the user, the user's edits read by the client, a refused edit leaving nothing, and a TCP client served on the GUI thread.
- `weave-view` (`tests/view.rs`, 8, and 2 unit tests): the view follows the server from its events; a drag is one step and its undo is read back; a wire drawn port to port connects and evaluates; the viewport; forms with values; `show_when`; Python's number formatting; a TCP client with pushed events.
- `tests/test_view_parity.py` (4): every bundled form row is the widget Qt builds (241 rows of 83 declarations; probed widgets with no kind and dynamic markers have no Qt renderer and are skipped); the `show_when` rules read the same; edge rows; 300 seeded group arrangements give Python's spec.
- `weave-gpui` (`tests/shell.rs`, 4, headless on GPUI's test platform): the shell draws the graph and its inspector edits it; dragging a header moves the node in one step; a wire dragged port to port connects and evaluates; the shell follows another client over TCP.
- Silk (`tests/test_silk_control_seam.py`, 5): an agent builds, configures, evaluates and reads a headless graph; the rules above the seam hold; the agent's own path is never evaluated; refusals and a dead transport are results; the gate against a Weave in another process.

**P3 gate.**
- Silk builds, evaluates and reads a graph in a headless Weave through the control API alone: **met**, in process and against a child process.
- Every operation the canvas can perform is reachable through it: **met for graph editing** (nodes, wires, values, titles, states, layout, colours, ports, groups, actions, undo and redo, evaluation, sessions). Still canvas-only: copy and paste, suite loading and hot reload, and view state (zoom, panels). Those join with P2's loader and the GPUI shell's own clipboard.

**Suites.** At the P1 baseline in 00, 01 and 11 (1,414 passed, 15 skipped), but for the intermittent `test_F3_focus_frames_the_whole_node_not_the_fragment_clicked`, which failed once in 01 and passed in 11. `test_a_canvas_with_an_engine_is_collected` failed once in an earlier 01 run and has passed since, alone and in full runs. Silk's own suite passes on its branch (828 passed; three modules that need the Silk submodule do not collect, as before).

**Left for P9.** A dynamic node's form needs its current shape as rows (`node.form`, a method of 1.1); text fields, a palette and keyboard input in the shell; the shell reading a Veil graph with Qt not loaded; Qt and GPUI side by side on one engine (the TCP path already does this across processes).

## P4: plugin components outside the build, hot reload, the thread budget

Kernels no longer have to be compiled into Weave. A plugin set's component can be a WASM component (sandboxed, for development and for code nobody has reviewed), a native library over a C ABI, or a child process, all three from one Rust crate, and all three reload in place while a graph is open.

### P4a (done): `weave-node 1.1`, the first draft-to-stable cycle

- `weave-contracts` gained `weave-node 1.1`: everything in 1.0, plus a guest that makes arrays and reads their elements directly, sets the state it saves, declares itself in full (the `weave-declaration-1` record) and migrates state saved under an older api. The C header `weave_node.h` (native libraries) and `process.md` (the child-process protocol) are part of the revision.
- It went in as `1.1-draft`, binding only with `WEAVE_CONTRACT_DRAFTS=1`, and was promoted to stable once its three binders and the gate tests passed: the folder is `contracts/weave-node/1.1`, the digest is frozen, and `current("weave-node")` is 1.1. A build that still names `1.1-draft` is refused (WL401, "which is stable"); a 1.0 component still binds under 1.0. The revision test checks that a minor revision only adds.

### P4b (done): the Rust guest SDK

- `sdk/weave-node` and `weave-node-macros`: a kind is a struct with `#[derive(Node)]` (ports, params with ranges and labels, class, `state_api`, `migrate`, declared `example`s) and an `impl Compute`; `export!` lists a crate's kinds. The same crate builds to a WASM component (`--target wasm32-wasip2`), a native library (`--features library`, `cdylib`), a child process (`--features process`, a bin calling `serve()`), or compiled in. The author writes no unsafe code, ABI or protocol.
- `weave-array` is the array layer and the Arrow C Data Interface, split out of `weave-core` so the SDK shares it.
- `plugins/demo-kernels` is the SDK's demonstration and test crate: `DemoGain`, `DemoCounter` (state api 2, migrating api 1), `DemoSpin` (parallel work on the allowance, cancellable), `DemoFail` (fails, panics, aborts on request).
- `weave-component ARTEFACT --provider native|process|wasm [--pin] [--write SET_DIR]` (in `weave-provider`) is the build tool's half: it opens a build as the host would, under the newest stable revision it binds, and prints or writes its `[[component]]` entry (revision, every kind, the digest with `--pin`), replacing a stale entry of the same id.
- Not built here: the SDK's WASM target. This environment cannot download Rust's `wasm32-wasip2` standard library, so the glue is type-checked (`--features check-wasm`) but not compiled to a component. The WASM tests use C guests made with `wit-bindgen c` and zig instead, which bind the same WIT.

### P4c (done): the providers

- `crates/weave-provider`: `Backend` (one loaded artefact), `PluginKernel` (the engine's `Kernel` over a backend, with state tagged by api and migrated on adopt), `Registry` (a node factory of plugin kinds), and `Components`, the plugin host's provider for the three kinds of component.
- **WASM** (`wasm.rs`, wasmtime 49): both revisions, bound by bindgen per revision folder; the revision is read from the component's imports and must be the manifest's. An instance pool; time, memory and fuel limits; an epoch deadline that turns a cancellation into a trap, so a kernel that never asks still stops. Its sandbox comes from the set's grants: `fs` entries become preopened directories (`$PROJECT` as `/project`, `$PLUGIN_DATA` as `/data`, `$HOME` as `/home`), `net` entries are checked host by host (see "After P4" below), refused network attempts are counted, and nothing else reaches it but standard error. 1.0 components read arrays as Arrow IPC.
- **Native library** (`library.rs`): `weave_node.h` over `libloading`, loaded from a versioned copy and never unloaded (its pool may outlive a call); arrays cross by the C Data Interface without a copy; panics stay inside. Not sandboxed: for signed-off code.
- **Child process** (`process.rs`): `process.md` over a pipe, large arrays through shared memory; one process per concurrent evaluation; a crash fails that evaluation only, and the next starts a new process.
- `weave_plugin::Host::reload(set, component)`: stage the new build beside the running one, lint it, check its kinds (it may add kinds, never remove one), swap every attached engine's nodes of those kinds, then commit, or abandon and keep the running build (WL320, WL321). A pinned (`sha256`) build does not reload. `Engine::hold`, `release` and `swap_kernels` make the swap: new evaluations of a held kind wait, the swap waits for running ones, and a node keeps its uid, wires, params and migrated state. A reload is not an undo step.

### P4d (done): the thread budget

- `weave_core::budget`: one budget, the core count unless `WEAVE_THREADS` or `set_total` says otherwise. The engine's pool is the budget, and compiled-in kernels' rayon loops nest on it. A library or process kernel holds a reservation of its allowance while it computes, and a second waits for room (never while nothing else is reserved).
- From Python (`weave.engine.budget`, `weave_rs.reserve_threads` and friends): the process pool is sized to the budget, each worker computation holds one thread while it runs, and Qt's global thread pool is capped to the budget.

### P4e (done): lint tier 2, conformance

- `weave_provider::conform` and the `weave-conform` CLI test the built artefact, so the language does not matter. Each kind's declared examples run in a harness: WL200 computes, WL201 the declared outputs within the declared tolerance, WL202 port types, WL203 declared outputs only, WL204 repeated runs agree, WL205 to WL207 time, memory and fuel budgets, WL208 it stops once cancelled, WL209 no capability its set was not granted (WASM only; a library or process is reported unchecked), WL210 what an example cost, WL211 a kind with no examples. Findings are the shared record, as tier 1's; the exit status is 0, 1 for an error, 2 for a set that cannot be read.

### P4f (done): from Python

- `weave_rs.PluginHost` starts WASM, library and process components itself (`weave_provider::Components`) and the Python provider only gets Python components. Their kinds are in one process-wide registry that every `weave_rs.Document`, `History` and `Engine.add_node` reaches after the compiled-in catalog; a host's kinds leave it when the host does.
- `weave.plugin.PluginHost` offers every provider this `weave_rs` has (`weave_rs.plugin_providers()`), passes the project (a WASM component's `/project`), and on `attach` hands the document's or canvas's engine to the Rust host, so reloads swap its nodes. `reload(set, component)`, `changed()` and `reload_changed()` are the watcher's calls.

### Tests

- `weave-provider`: `tests/native.rs` (7): a library and a child process compute and keep failures inside (a crash takes only its process down); a library built against another revision is refused naming both; a reload waits for the evaluation in flight, for a library and a process; an allowance sizes the kernel's pool and is reserved from the budget; an edited crate reloads as a native library during an evaluation. `tests/wasm.rs` (7): a 1.1 component computes and keeps its state; a component is the revision its manifest names or is refused; a 1.0 component binds and reads arrays as Arrow IPC; tensors and complex values as their extension types; cancelling stops a kernel that never asks; an edit reloads a running component with undo intact; a build that does not start keeps the running one. `tests/conform.rs` (4): each tier 2 rule caught on a C guest built to break it, a clean kind kept clean; a native kernel ignoring cancellation; the sandbox's file grant; the CLI. `tests/component_tool.rs` (3).
- `weave-contracts`: 1.1 promoted, its draft name refused, 1.0 still bound; minor revisions only add. `weave-plugin`: the draft of a stable revision, and an unknown one, refuse a set (WL401).
- `tests/test_plugin_providers.py` (7): a library set and a process set load from Python and their kinds are document kinds; a session of plugin kinds reopens with ghosts, saves back unchanged and binds on load; a reload swaps an open node in place, is neither an undo step nor a change of content, and a broken build is refused with the running one kept; a worker process holds a thread of the budget; Qt's pool is capped.

**P4 gate.**
- **Edit to reload of a WASM node under 2 s**: met with a C guest (about 1.3 s: 0.36 s to build, 0.9 s of which almost all is waiting for the evaluation that was running). A Rust-built component could not be compiled here (see P4b).
- **Reload during an evaluation is safe**: met for all three providers. The swap waits for the evaluation in flight, which finishes on the old build, and the next runs on the new.
- **The same crate reloads as a native library and uses all cores within its allowance**: met. `demo-kernels` edited, rebuilt and reloaded during an evaluation in about 1.75 s (0.55 s of cargo, the rest waiting for the running evaluation), and `DemoSpin` reports every thread of its allowance taking part (two on this machine, which has two cores).
- **Undo still intact**: met. A reload adds no undo step, and undo and redo work across it, computing on the new build (in Rust for WASM and libraries, and from Python through `RustDocument`).

**Suites** (Silk and Veil checkouts in `$WEAVE_PLUGIN_SOURCES`):
- **00 and 01:** exactly at the P3 baseline: the same 18 failures, 1,577 passed (7 new) and 13 skipped. The 26 empty-array cases of P2's run 00 are gone with that test's fix.
- **11:** the same, plus the intermittent `test_F3_focus_frames_the_whole_node_not_the_fragment_clicked`, which passes alone with the same flags.
- **Rust:** workspace clippy is clean and every test passes, including the WASM tests (C guests built with zig) and the gate timings above.

**Left for later.**
- ~~The SDK's WASM build of a Rust crate, and the WASM gate with it, on a machine with the `wasm32-wasip2` target.~~ Done with D3: the target installs here now, and a written crate builds to a component that passes tiers 1 to 3.
- The canvas can make plugin kinds only through `RustDocument` today: a `NODE_REGISTRY` class for kinds without a Python class, and a file watcher calling `reload_changed`, belong with P9's canvas work (done in P9d).
- ~~`net` grants are not matched host by host yet~~: done after P4, see below.
- ~~`weave-control 1.1` as a draft revision~~: done after P4, see below.

## After P4: `net` grants host by host (done)

A WASM component is now held to its set's `net` entries host by host, not just "some network or none" (`weave_provider::net`).

- **Entries** (`weave_plugin::capability::NetEntry`): `*`; a host, `example.org` or `example.org:443`; every name under a domain, `*.example.org` (not the domain itself); an address, `192.0.2.7`, `[2001:db8::1]:8080`; a network, `10.0.0.0/8`. Names are matched without case or a trailing dot. An entry that reads as none of these is `WL322` (error) in the manifest and grants nothing.
- **Names are checked at lookup.** The sandbox sees addresses when a component connects, so Weave answers WASI's `ip-name-lookup` itself (bound by `bindgen!` from a copy of the WASI 0.2.12 WIT, shadowing wasmtime-wasi's): a name no entry grants is `access-denied`, and the addresses a granted name resolves to are remembered with that entry's port.
- **Addresses are checked at connect and send.** An address is reachable when an address entry covers it or a granted name resolved to it, on the granted port. A made-up address (a hard-coded IP, a resolver of its own on UDP port 53) is refused unless granted as an address. Binding is for clients only (the unspecified address, an ephemeral port); listening and accepting need `*`.
- **Every refusal is counted**, as before, so the conformance lint still reports a component that tries the network without a grant.
- Library and process components are not fenced (they are native code); for them the grant stays the person's recorded yes, as P2 set out.

**Tests.** `net.rs` unit tests cover reading entries, name and suffix matching, ports, networks, mapped IPv4 addresses, binding and counting. `tests/net.rs` builds a C component against a world that also imports WASI sockets (`common::cguest::net_world`) and has it look a name up and connect to a listener the test opens, under eleven grants: none, a name, a name on the right and on the wrong port, another name, a literal address with only a name granted, the address, its network, another network, `*`, and a granted but closed port (the network's refusal, not the sandbox's). `WL322` has its own test in `weave-plugin`. Workspace clippy is clean and every Rust test passes.

## After P4: `weave-control 1.1-draft` (done)

The control API can load and reload plugin sets, bind ghosts and give a node's form. These are a draft revision, so they can still change before 1.1 is frozen.

- **The table.** `weave-control 1.1` is a `Draft` row with no frozen digest; its folder `contracts/weave-control/1.1-draft/methods.json` is 1.0's methods followed by the draft's (a minor revision only adds). The contract test checks both files: 1.0's is unchanged.
- **Served only with drafts on.** `Control::with_drafts` (default: `WEAVE_CONTRACT_DRAFTS=1`); without it a draft method is `METHOD_NOT_FOUND` naming `1.1-draft`. The handshake reports `drafts` (`["1.1-draft"]` or `[]`), accepts `revision: "1.1-draft"` only when served, and still answers `revision: "1.0"`. `weave.methods` and MCP's `tools/list` add the draft's methods (with `revision`) when served.
- **The methods.**
  - `plugins.list`: the loaded sets (id, version, kinds, components with provider, contract and whether the artefact `changed` on disk), the sets refused by the last load, the providers.
  - `plugins.load {roots?}`: the load report; without `roots`, the host's own.
  - `plugins.reload {set, component}`, or neither for every changed component: the reload reports. Not an undo step.
  - `plugins.unload {set}` (added after P6): `{set, kinds, open}`. See "After P6 and P9".
  - `document.reconcile`: `{bound, missing, failed}`. The default binds the document's placeholders (`Document::reconcile`); a canvas rebuilds its ghosts (`weave.canvas.rehydrate`), and names their classes.
  - `node.form {uid}` or `{kind}`: the declaration's control rows with each parameter's value and `enabled` (at defaults for a kind) -- what `weave-view`'s `Form` and the Qt renderer build widgets from.
- **The API never grants a capability.** A set asking for one the project has not granted loads only if the plugin host's own *ask* says yes: the person's answer on a canvas, or `--grant-new` given when the headless server was started. Otherwise it is refused (`WL314`) and `plugins.list` shows it under `refused`.
- **Hosts.** `Session` has four new hooks (`plugins_list`, `plugins_load`, `plugins_reload`, `reconcile`) with defaults (unsupported; the document's reconcile). From Python, `weave.control.PluginHooks` implements them over a `weave.plugin.PluginHost`: `DocumentHost(document, plugins, plugin_roots)`, `serve(..., plugins=, plugin_roots=, drafts=)`, `CanvasHost(..., plugins=)` and `serve_canvas(canvas, drafts=True, plugins=...)`. The same launch now is `weave-dev serve ROOT --project DIR --grant-new` (its `ControlClient` counterpart was `spawn(plugins=, project=, grant_new=, drafts=)`). A headless host's `graph.kinds` now includes the kinds plugin components serve. `weave_rs.ControlServer(target, host, drafts)`; `ControlServer.methods(drafts)`.
- The Rust-only `NativeSession` gained a plugin host after P9 (`--features plugins`; see "After P6 and P9").

**Tests.**
- Rust (`weave-control`): served only with drafts on, the handshake and MCP listing, `node.form` against the catalog's arithmetic node and at defaults, reconcile of a ghost (missing, not an undo step), and the plugin methods unsupported without a plugin host.
- Python (`tests/test_control_plugins.py`, 7 tests):
  - not served without drafts;
  - a client loads a `native` set, lists it, places and evaluates its kinds, and reads a form;
  - a reload through the API: `changed`, swapped, not an undo step, and a broken build refused;
  - the API never grants (`WL314`, listed as refused);
  - a ghost from another process stays missing until its set loads, then binds;
  - a spawned server with `--plugins`, `--project`, `--grant-new` and `--drafts`;
  - a canvas serves the draft.
- `test_plugin_host.py`'s contract table now expects the draft row.

## P5: the Python SDK, tier 3 for Python, Python workers, the componentize-py trial

P5 gives Python nodes what P4 gave Rust ones: one authoring surface, a node file that runs in process or in a worker, a worker reload, and a code lint. The trial of componentize-py is written down below.

### P5a (done): the SDK, `weave.sdk`

- **`@node`** makes a declarative node (`NodeDef`) of a function, registered with Weave. Parameters become ports and controls: an annotated parameter is an input; a default makes a control (a plain number, bool or string becomes `Float`, `Int`, `Bool` or `Text`; or give a control); both make an input whose control stands in while it is unconnected (`BIDIRECTIONAL`, P1's rule). `outputs` names what it returns (a name, names, or `{name: datatype}`); a parameter named `ctx` gets the `ComputeContext`. `category`, `description`, `tags`, `examples` (what tier 2 runs), `capabilities` (held to the set's, `WL319`) and `state_api` go into the declaration. A default that makes no control is a `SpecError`.
- Class-style nodes stay `NodeDef` subclasses (re-exported, with `register`).
- `definitions(module)`, `declarations(module)`, `load(path)`, `check(path)` (tiers 1 and 3).
- `python -m weave.sdk declare | check | serve | component NODES.py`. None of it imports Qt.

### P5b (done): Python workers, restart-reload

- A `process` component whose `path` is a `.py` file is a Python node file: each process is `python -m weave.sdk.worker FILE`, speaking `weave-node 1.1`'s child-process binding (`process.md`) -- the same provider, frames and shared memory as a Rust process component. No manifest change: the artefact's extension says how it starts.
- `weave.sdk.wire` is the protocol's Python side (frames; values; arrays inline under 4096 bytes, else a shared-memory file the receiver maps and unlinks). `weave.sdk.worker` answers `describe`, `compute` (a fresh instance per compute, saved state restored first and sent back when it changed; `cancel` makes `ctx.is_cancelled()` true; `progress` and `display` reach the host as `progress` and `status`), `migrate` (the definition's `migrate_state`) and `bye`. Standard output is the protocol, so a node's prints go to standard error.
- The interpreter is the one `weave_rs.set_process_python(executable, sys.path)` names -- `weave.plugin.PluginHost` sets its own -- else `$WEAVE_PYTHON`, else `python3`. A worker runs the file where it is (it imports its neighbours) and holds one thread of the budget.
- **Restart-reload.** A reload starts new workers on the file as it is now and stops the old ones once their last evaluation ends: Python's only safe reload (in-place module reload leaves stale classes and Qt objects). It is the process provider's existing reload, so the open nodes are swapped in place and it is not an undo step; a file that no longer imports is refused and the running workers stay. `changed()` watches the node file itself, not the modules it imports.
- A worker that dies fails its compute with the exit status; the next compute starts a new one.

### P5c (done): tier 3 for Python, `weave.sdk.lint`

Ruff has no plugin interface (its rules are compiled in), so Weave's rules are AST checks of their own and Ruff runs beside them through an adapter. Both write the findings record of tiers 1 and 2, with `location` as `file:line:col`.

- **Weave's rules**, over *compute code* (a function made a node with `@node`, every `compute` method) and *main-thread hooks* (`on_finished`, `cleanup`, the methods an `Action` names with `on_click`):
  - (numbered WL500 to WL506 until D2)
  - `WL520` (error): the file does not parse;
  - `WL521` (error): Qt in compute code (imported or used);
  - `WL522` (warning): the node module imports Qt at its top, so it cannot run in a worker or headless;
  - `WL523` (warning): compute code writes module-level state (`global`/`nonlocal`, a write into a module-level name, or a mutating call on one);
  - `WL524` (warning): a blocking call in a main-thread hook (`time.sleep`, `subprocess`, network, `input`);
  - `WL525` (warning): unseeded randomness or the clock in compute code (what tier 2's `WL204` sees from outside);
  - `WL526` (info): `print` in compute code.
- **Ruff** (when installed): `ruff check --select E9,F,B`, each finding `ruff:<code>`; syntax errors and undefined names (`E9`, `F82`) are errors, the rest warnings.
- `python -m weave.sdk.lint FILE... [--json] [--no-ruff]`: exit 0 clean or info only, 1 warnings, 2 errors (as `weave-conform`).

### P5d (done): the componentize-py trial

componentize-py 0.25.1 (CPython 3.14 for WASI) builds a node file into a `weave:node 1.1` component: `python -m weave.sdk component NODES.py -o NODES.wasm` (`weave.sdk.component`), with the SDK and the pure-Python part of `weave.spec` inside, run once at build time (componentize-py pre-initialises). The WASM provider loads it like any component: sandboxed by the set's grants, hot-reloadable. Arrays reach a component node as Python lists. Measured here on two small pure-Python nodes:

| | |
|---|---|
| Build | 12.9 s |
| Size | 19.5 MB (CPython and the standard library) |
| First load (compiling the component) | 7.5 to 9.6 s |
| Load with the compiled code cached | 0.19 s |
| A compute | 0.3 ms |
| C extensions | **No.** `import numpy` fails at build time: the installed NumPy's `_multiarray_umath.cpython-313-x86_64-linux-gnu.so` cannot load into CPython 3.14 for WASI. A WASI build of the extension, for that CPython, would be needed; none is on PyPI, and none was tried. |

The first load was the cost to fix, so P5 turns on wasmtime's compile cache for every WASM component (`~/.cache/weave/wasmtime`, or `$WEAVE_WASM_CACHE_DIR`; `WEAVE_WASM_CACHE=0` turns it off). **Verdict:** componentize-py is usable for pure-Python, sandboxed nodes (an LLM's or an unreviewed node, glue, formatters), at 20 MB a component. Nodes that need NumPy, SciPy or anything compiled run in a worker (`weave.sdk.worker`) or in process.

### Tests

- `tests/test_sdk.py` (10 tests):
  - a function becomes a declared node (ports, roles, examples, category);
  - a default that makes no control is refused;
  - the CLI declares and checks with Qt blocked;
  - **the gate test:** one node file in a `python` component and in a `process` component gives the same results (a float, an array through shared memory, an error), in this process or in a worker;
  - a worker that dies fails its compute, and the next compute starts a new one;
  - a worker reload restarts it on the rewritten file, and a file that no longer imports is refused;
  - tier 3's rules, each where it is broken, and a clean file;
  - Ruff's findings join tier 3;
  - a pure-Python file builds into a component that loads and computes.
- Rust: the Python-worker plumbing (`process.rs`).
- `weave-lint-rust`, tier 3 for Rust, which P6 needs, came with P5: Weave's rules for a kernel's `compute` (`WL510`–`WL516`, see its crate docs) as a `syn` pass, and Clippy's findings through `cargo clippy --message-format=json`. Its unit tests break each rule, and a CLI test lints the demo crate (Clippy clean, the `unwrap` infos) and exits by severity.

### P5 gate: met

- **One SDK node runs in-process and in a worker:** met. The same file runs as a `python` component and as a `process` component, with the same results; the worker's results come from another process.
- **Trial result written down (size, start time, C-extension support):** met, in P5d above.

**Suites.**
- **00 and 01:** the P4 baseline's failures, plus in 00 the intermittent F3 focus test and `test_the_native_solve_is_faster_per_evaluation`. That one is a timing comparison, and it ran while a release wheel was compiling; it passes alone. Passed: 1,582 and 1,584 (the new control-API tests).
- **11:** the same, plus two failures caused by the SDK itself. `weave.sdk.__main__` set `WEAVE_HEADLESS` and `WEAVE_SDK_WORKER` when imported, and `test_imports` imports every module, so registration was off for the rest of that process. It now sets them only when the CLI runs, and both tests pass. A full rerun of 11 after the fix: exactly the P4 baseline's 18 failures, 1,594 passed (the intermittent F3 test passed this time).
- **Rust:** workspace clippy is clean and every test passes.

**Left for later.**
- WASI builds of NumPy for componentize-py's CPython (none on PyPI).
- `changed()` watches a Python node file, not the modules it imports.
- ~~The existing `weave_lint` package (WV rules for Qt node classes) and `weave.sdk.lint` (declarative and SDK nodes) stay separate linters.~~ One command over both since D2.

## P6: Silk's node-dev toolset, the scratch set, promotion on the approval seam

From a spec, an agent writes a Rust compute node, and Silk carries it through every step to a person's sign-off: tier 1 before any code, a Python reference as the oracle, a scaffolded guest crate, lint tiers 1 to 3, a proof against the reference, a hot-load into the project's `scratch` set, a benchmark in Weave, and promotion into a real plugin set. Weave gives the loop its tools (P6a); Silk's tools drive them (P6b, Silk branch `p6-node-dev`).

### P6a (done): Weave's half

- **Per-node compute timing.** The engine times each kernel `compute`, the compute alone without gathering inputs (`Timing`: runs, last, mean, min, total; `Engine::timing`, `reset_timing`). The control API serves it as `node.timing` (1.1-draft, with `reset` for after a warm-up).
- **`weave-component --declarations FILE`** writes what a built artefact declares, so tier 1 lints the build itself and not the source.
- **`weave.sdk.rust`**:
  - `scaffold` writes a guest crate for a declared kind (`python -m weave.sdk scaffold-rust`);
  - `build` builds it for any provider, with compiler errors returned as findings (`rustc:<code>`, at `file:line:col`);
  - `write_set` puts a component into a set and keeps the set's other components;
  - `check` runs tiers 1 to 3: `weave-component --declarations` and `weave_rs.lint`, then `weave-conform`, then `weave-lint-rust` with Clippy. The workspace's binaries are built on first use.
- A list of numbers for an `ndarray` port reaches the kernel as an array directly. It used to go through a JSON tree on every compute: about 4 ms for 100,000 samples, now about 0.5 ms.
- `weave.sdk`: a string annotation (`"np.ndarray"`, or any annotation under `from __future__ import annotations`) names its datatype.

### P6b (done): the toolset, in Silk

`functions/node_dev.py` holds the steps and `functions/tools/node_dev_tools.py` the tools, mounted as the `node_dev` tool group. The tools are:

- `node_dev_declare`: the spec (ports, params, examples with expected outputs, `budget_ms`, `speedup`, `tolerance`, input generators) becomes a declaration that must lint clean;
- `node_dev_reference`: the reference, a `weave.sdk` `@node` whose body the agent writes, checked against the examples;
- `node_dev_scaffold` and `node_dev_write_kernel`: the crate, then its `src/lib.rs`;
- `node_dev_build`: release build into the scratch set, then tiers 1 to 3. It also checks that the build declares the declared ports and params;
- `node_dev_prove`: the examples and generated cases, kernel against reference, within the tolerance;
- `node_dev_load`: the scratch set (the kernel and its reference, a Python worker) loaded or reloaded in place through `plugins.load` and `plugins.reload`;
- `node_dev_bench`: a test graph built through the control API, each node triggered N times and timed with `node.timing` (the fastest compute), then taken down. It checks the declared speedup and budget;
- `node_dev_promote`: the crate, the library and a `PROVENANCE.json` go to a named set under the user plugin root, and the kernel leaves the scratch set;
- `node_dev_status`.

Who is asked:

- **Building and proving run processes and enter neither Silk's process nor Weave's.** They are cargo and a fresh interpreter (`python -I`) that loads the kernel and imports the reference. They are `risk="high"` tools, gated by the Role and risk axis like Silk's `run_python` and `cargo_build`.
- **Loading into Weave asks every time** (D77's rule). A native library and a Python reference run with the Weave process's authority, so the request carries the code (the kernel and the reference, or their diffs since the last load), and no grant, preset or "don't ask again" lowers it. Only a proven build is offered. A set of WASM components would be sandboxed by its grants and need not ask, but this environment has no `wasm32-wasip2` target (rustup does not run here), so kernels build native.
- **Promotion asks every time and is the person's decision.** Before anyone is asked, the floor checks that the build, the proof and the bench passed on the same build. A classifier bound with `bind_signoff_advisor` adds a suggestion to the request; it never answers it.

### Tests

- Weave:
  - `tests/test_sdk_rust.py` (6 tests): the scaffold's fields, examples and other shapes; a written crate builds, declares its kind and passes tiers 1 to 3, while unwritten it fails tier 2; a compile error comes back as a finding at its line; the CLI; a string annotation's datatype; a set keeps its other components;
  - `weave-control`: `node.timing` counts computes and starts over on reset;
  - `weave-provider`: `--declarations` is what the build declares and lints clean; numeric lists become arrays and anything else does not;
  - `weave-provider`: the plugin cache sweep.
- Silk, `tests/test_silk_node_dev.py` (5 tests, through tool dispatch, with a scripted person on the decision seam and a headless Weave as a child process):
  - **the gate test**, below;
  - a kernel that is right on the examples but wrong on long signals is not proven, and is not offered for loading;
  - a bad spec and a compile error come back as findings, and the steps come in order;
  - a reference that misses an example is not the oracle;
  - denied or unasked, nothing loads and nothing is promoted.

### P6 gate: met

**From a spec, Silk delivers a Rust node that passes tiers 1 to 3, beats its reference by the declared factor and is promoted after sign-off.** The gate test declares `SumSquares` (an array in, a float out, a `scale` parameter; required speedup 5, budget 50 ms), writes a Python loop as the reference and a Rust iterator as the kernel, and then:

- the build passes tiers 1 to 3 with no error;
- the kernel agrees with the reference on the 2 examples and 6 generated 100,000-sample cases;
- the person is shown the code and approves the load;
- the bench measures 0.49 ms against 8.9 ms, an 18-fold speedup;
- a second load asks again, though the person had said "don't ask again";
- the promotion request carries the classifier's suggestion and the person's answer decides it. The promoted set loads in a fresh plugin host.

**Suites.** Run with everything from P9d and P6 in place (the final wheel):
- **00 and 01:** exactly the P4 baseline's 18 failures; 1,605 passed each.
- **11:** the baseline's failures, without the intermittent F3 focus test (it passed this time), plus `test_legacy_graph_loads_into_declarative_nodes`, an intermittent of flag set 11 that earlier runs (C1) also showed. It passes alone and next to the new SDK tests. 1,604 passed.
- **Rust:** workspace clippy is clean and all 258 tests pass.
- **Silk** (`p6-node-dev` against its base, `p2-plugin-manifest`): 833 passed against 828, the 5 new tests. Both have the same 3 collection errors: modules that import `weave.plugins.silk`, which a separate Silk checkout does not provide.

**Left for later.**
- ~~WASM kernels for the loop. They need the `wasm32-wasip2` target, and would load sandboxed by their grants without asking.~~ Done with D3, which asks once per build instead of not at all.
- ~~A kind added to a scratch set that is already loaded loads with the next session; a promoted set loads with the next session too. Both need a `plugins.unload`.~~ Done after P6: `plugins.unload` (see "After P6 and P9" below).
- ~~Front ends do not mark the scratch set's kinds as unreviewed yet.~~ Done after P6.
- ~~An in-process `LocalControl` with a plugin host must be called on the thread that made it.~~ Done after P6: calls from other threads run on the owner thread.

## P9: the GPUI front end

P9 builds the GPUI front end on **GPUI Kit 0.8** (GPUI as `gpui-pre` 0.3.9, with gpui-component and its assets), with **GPUI Fast** as a feature (`weave-gpui --features gpui-fast`). The P3 shell moves off `gpui` 0.2.2. gpui-flow (MIT), ferrum-flow and gpui-node-graph (Apache-2.0) were read for ideas and portable code, not as dependencies; the analysis, the licence rules and the order are in `docs/P9_GPUI_KIT_AND_NODE_GRAPHS.md`, and the notices of what was ported are in `THIRD_PARTY_NOTICES.md`.

### P9a (done): the toolkit

- `weave-gpui` (edition 2024) opens its window through `gpui_kit::application`, `init` and `open_window` (a kit `Root`), and draws with kit widgets: `Button`, `Checkbox`, `Radio`, `Progress`, and `Input` with `-`/`+` steppers for numbers (a value commits on Enter or blur, one undo step).
- A toolbar: undo, redo, evaluate, fit, arrange, wire style, copy, paste, delete.
- Every drawn element has a selector for tests (`node:`, `header:`, `port:`, `field:<k>:input|-|+`, `tool:<id>`, `catalog`, `catalog:<kind>`).

### P9b (done): what was ported into `weave-view`

Toolkit-free, so the Qt canvas or another front end can use them:

- `geometry.rs`: xyflow's Bezier rule (`bezier`, `CURVATURE`), an orthogonal route, `WireStyle` (bezier, orthogonal, subway), and `Layout::visible` for culling;
- `subway.rs`: node-graph-core's orthogonal "subway" router;
- `arrange.rs`: ferrum-flow's layered layout (`layered`, `Spacing`), one undo step.

### P9c (done): editing on the canvas

- A wire let go over empty canvas opens a catalog of the kinds that can take its type (`types.connects`, a 1.1-draft method); the chosen kind is placed there, already connected.
- Copy and paste (with the wires among the copied nodes), delete, snapping with guides, dimmed ports that a dragged wire cannot reach, a painted grid, and culling outside the view.

### P9d (done): plugin kinds on the canvas, the reload watcher

- `weave_rs.PluginKernel(kind)` runs a WASM, library or process component's kernel from Python and follows reloads, its state carried over.
- `weave.plugin.component_kinds` gives each such kind a `NodeDef` class from its declaration, registered while a host holds it (released on `PluginHost.unload` or when the host goes), so the Qt canvas places, saves, undoes and evaluates it like any node, and a canvas's ghosts of it bind on load.
- `Kernel::reloads()`: a reload swaps component kernels only, never a Python node of the same class name that runs the plugin kernel itself.
- `PluginWatcher` (any loop) and `weave.canvas.plugin_watch.CanvasPluginWatcher` (a Qt timer) call `reload_changed`; the headless server takes `--watch SECONDS`.
- The plugin cache (`$TMP/weave-plugin-cache/<pid>`) now sweeps the folders of ended processes; before, every process left its copies behind.

### Tests

- `apps/weave-gpui/tests/shell.rs` (8 tests, on both GPUI backends): the shell draws a graph and its inspector edits it; a header drag is one move; a wire dragged port to port connects and evaluates; the shell follows another client over TCP; the kit form takes typed numbers and text; a wire let go over nothing opens the catalog and places a connected node; arrange, copy, paste and routed wires from the toolbar; only nodes on screen are drawn.
- `crates/weave-view/tests/view.rs` (13 tests, toolkit-free): the view follows the server's events; drags, zoom and fit; forms from declarations and their `show_when` rules; the line client over TCP; snapping with a guide; the layered arrange as one undo step; a drawn wire reaching only ports its type connects to; copy and paste with wires and values; painting only what is on screen, and routing around nodes.
- `tests/test_canvas_plugin_kinds.py` (3 tests): a component kind gets a class from its declaration and keeps its state; unloading takes it away; the canvas places one and the watcher reloads it.
- **The gate tests**, `tests/test_gpui_gate.py` with the window half in `apps/weave-gpui/tests/remote.rs` (they run when `WEAVE_GPUI_GATE=1` or the GPUI crate is built):
  - a headless Weave with PySide6 blocked serves a saved Veil graph; the window opens it, evaluates it from its toolbar (the reflectance matches the quarter-wave formula) and types an angle into its inspector, one undo step on the server;
  - a Qt canvas serves its control API over TCP; the window types a value and drags a node; the canvas shows both and undoes them as its own steps.

### P9 gate: met

- **A GPUI window opens a saved graph and edits it through `Document` (R10):** met, by the first gate test.
- **It evaluates a Veil graph with Qt not loaded:** met, by the same test.
- **Qt and GPUI run side by side on one engine (R10):** met, by the second gate test.
- **A non-Qt renderer builds the same form (R7):** met; the inspector renders `node.form`'s rows with kit widgets.

**Suites.** The first run, with P9d in place, showed two failures against the P4 baseline in 00 and 01:
- The intermittent F3 focus test.
- `test_a_canvas_with_an_engine_is_collected`. It passed alone, with its own file, and with each half of the files before it. It failed only with all of them, because a pool job that had just finished could still hold the engine during the test's three collection rounds. The test now waits for collection, up to 5 s.

In 11, the run matched the baseline, and the F3 test passed. The final runs, after P6, are under P6 above: 00 and 01 match the baseline exactly.

**Left for later.**
- The frame-time benchmark that decides whether `gpui-fast` is the default (a 500-node graph: idle, pan, an evaluation updating 50 nodes). It needs a display and a GPU; this container has neither.
- ~~A dangling wire is not drawn.~~ Done after P9. (This item first read "while it is dragged", but the wire being drawn was already shown, through `pending_wire`. The gap was a wire whose port has gone; see below.)
- ~~The Rust-only `NativeSession` has no plugin host.~~ Done after P9.

## After P6 and P9: unload, unreviewed kinds, calls across threads, dangling wires, a Rust-only plugin host (done)

These are the left-for-later items of P6 and P9 that do not need the `wasm32-wasip2` target, a display or a GPU.

### `plugins.unload` (weave-control 1.1-draft)

- **The method.** `plugins.unload {set}` returns `{set, kinds, open}`.
  - The set's kinds leave the namespace, the registry and the palette, so no new node of them can be made.
  - `open` counts the open nodes that keep running the build they have.
  - A set that is not loaded is refused (`REFUSED`). MCP marks the method destructive. It is not an undo step.
- **Open nodes move when the kind comes back.** `weave_provider::Components::forget` releases a set's components and remembers their kinds. When a set that provides one of those kinds registers, its build is swapped into the open nodes in place, with state carried over (`Engine::swap_kernels`, emitting `rebound`). That set can be:
  - the same set again, rebuilt or grown;
  - the set a kind was promoted to.

  A canvas's generated class (`weave_rs.PluginKernel`) keeps its build while the kind is out of the registry, as engine nodes do, rather than failing.
- **Python.** `PluginHost.unload` returns the bare kinds, and `PluginHost.open_nodes(kinds)` counts the open nodes. The hook is `PluginHooks.plugins_unload`, and the Rust session's hook is `Session::plugins_unload`. A `python` component's classes stay where its provider put them.
- **Silk's node-dev uses it.**
  - Builds are linted and proven in a staging set, `ROOT/staging/scratch`, which only the proof harness loads.
  - The scratch set Weave loads, `ROOT/sets/scratch`, receives a build only at `node_dev_load`, after the person's yes. That build must match the proven digest.
  - A kind already in the loaded set is reloaded in place: only its own components, and only if they changed. Before this, a load reloaded every changed component, including builds nobody had approved.
  - A kind new to the set reloads the set (unload, then load).
  - `node_dev_promote`, given a Weave, moves the kind at once. It unloads scratch, loads the promoted set (from the build that was loaded and benchmarked), then loads scratch again with what is left.
  - A Weave without `plugins.unload` falls back to "the next session".

### Unreviewed kinds

- `weave_plugin::SCRATCH_SET` is `"scratch"`, a project's scratch set (decided: one per project). Its kinds carry the tag `unreviewed` (`weave_plugin::UNREVIEWED`) in their declarations' `meta.tags`, and `plugins.list` marks the set `"unreviewed": true`.
- **Qt.** The generated class is named "Kind (unreviewed)", in the palette, the menus and a new node's header, and has `node_unreviewed = True`.
- **GPUI.** The catalog uses `weave_view::kind_label`, and a node of such a kind shows an "unreviewed" badge on its header (selector `unreviewed:<uid>`).
- A promoted kind loads from its own set and carries no tag.

### Calls from another thread

- `weave.control.OwnerThread`, the base of `LocalControl` and `CanvasControl`, makes `call` safe from any thread.
  - On the owner thread a call runs at once.
  - Once the owner pumps (a canvas on its timer from the start, a headless owner after its first `pump()`), a call on another thread is queued and waits for the next pump. Until then such a call runs directly, as before, which a document without a plugin host allows. Queuing from the start would hang Silk's control-seam tests, whose owner never pumps.
  - A call nobody pumps fails after `timeout` (300 s) with `UNSUPPORTED` and is dropped, not run late.
- So Silk's tools, which run on a worker thread, can drive a canvas, or an in-process document with an unsendable `weave_rs.PluginHost`, directly.

### Dangling wires

- `weave_view::Layout` keeps a wire whose port has gone: a dynamic node that reshaped, or a ghost that does not list the port. The document keeps such wires (P2d).
- The wire is drawn to that node's edge beside its header, marked `WireCurve::dangling`. The shell strokes it red, and it can be picked to remove.

### A plugin host for the Rust-only Weave

- `weave-control --features plugins` (WASM with `plugins-wasm`) adds `NativeSession::with_plugins(roots, grants, grant_new, project)`. It is `weave_plugin::Host` with `weave_provider::Components` and a document whose factory asks the core's catalog, then the plugin registry. It serves `plugins.list`, `load` (then binds ghosts), `reload` and `unload`.
- `python` components and compiled-in crates other than the core's are refused. The API never grants a capability; `--grant-new` answers yes for the person who started it.
- `NativeSession::engine` is now an `Arc<Mutex<Engine>>`, so a reload can swap its nodes.
- **Entry points.**
  - `weave-control --plugins ROOT [--project DIR] [--grant-new]` serves the draft.
  - `weave_view::Local::with_plugins`.
  - `weave-gpui --features plugins` with `--plugins ROOT`: the window's own session loads the sets, with no server.

### Tests

- **Suites.** 00, 01 and 11 match the P4 baseline's failures (18 each). In 11, the intermittent F3 test passed. Silk: 831 passed, plus the 3 known collection errors.
- **Python.**
  - `tests/test_control_plugins.py` (+2):
    - an unloaded set's kinds are gone, its open node runs on, and the rebuilt set loads with the node moved (`rebound`) and no undo step;
    - a kind moves from `scratch` to the set it was promoted to, which was refused while scratch owned the kind.
  - `tests/test_control_threads.py` (5):
    - a worker's calls run on the owner, and reach an unsendable plugin host;
    - errors come back to the calling thread;
    - an unpumped call times out and is dropped, and only the owner pumps;
    - a canvas serves a worker on its timer;
    - until the owner pumps, a worker's call runs directly.
- **Rust.**
  - `weave-control/tests/native_plugins.rs` (2, `--features plugins`):
    - load, list (unreviewed), evaluate, unload (the open node runs on), load again (moved), reload a rebuilt library;
    - unsupported without a host, and a capability refused without `--grant-new`.
  - `weave-view`: a wire whose input went is dangling, ends at the node's edge, and can be hit.
  - `weave-gpui`: the header badge.
- **Silk** (`tests/test_silk_node_dev.py`):
  - the gate now also checks that nothing reaches the loaded scratch set before the yes;
  - the promotion moves in the same session (`fast_math` owns the kind; scratch keeps the reference, still unreviewed);
  - a second kind added to a loaded scratch set loads in the same session, beside an open node.

## Decided 2026-10-24: the work it means (D1, D2 and D3 done)

The manifest's open questions were answered on 2026-10-24 (see its list). Three of the answers need new work.

### D1 (done): plugin ids are a publisher and a short id

Settled 2026-10-25 (three follow-up answers):
- **Kind names stay unique across all sets.** Set ids may repeat across publishers, but a bare kind name has one owner (WL316), so saved files keep bare kind names and need no change. This replaces the first gate wording, "their same-named kinds both place".
- **Who may use publisher `weave`, until signatures.** Sets under Weave's bundled path, or under first-party roots the host is given (`WEAVE_FIRST_PARTY_ROOTS`, `PluginHost(first_party=...)`: the Silk and Veil checkouts). Anywhere else the set is refused.
- **The format.** `weave-plugin 1.1` carries `publisher`. It went in as a draft and was promoted to stable once the gate passed. Silk's and Veil's manifests moved to it.

What was built:
- **`weave-plugin 1.1` (stable, frozen `45f0ade0…`).** It adds `[plugin] publisher`, which is required and must be an id. A 1.0 manifest names no publisher and loads as `local/<id>`, with the info finding `WL324`.
  - `Manifest::full_id()` is `publisher/id`. `to_json` adds `publisher` and `full_id`.
  - A requirement may name a full id (`weave/veil >=0.2`).
- **Keyed by the full id:**
  - the host's loaded sets, the resolver's candidates and duplicates (`WL308`, now per full id);
  - capability grants;
  - kind ownership, so a qualified kind is `weave/veil:VeilSolveNode`;
  - the provider's running components.
  - `plugins.list` reports `id` (full), `short_id` and `publisher`. The load report's `loaded` and `refused` are full ids.
- **Short ids resolve** in `requires`, `plugins.unload`, `plugins.reload`, `PluginHost.unload`/`revoke`, `Host::resolve_set` and `LoadReport.get`. A short id goes to `weave/<id>` when that set is known, else to the only set with that short id. When several match, it is `WL325` and the caller gives the full id.
- **The reserved publisher.** `HostInfo::first_party` holds the first-party roots. A set elsewhere that names `weave` is refused with `WL323`.
  - Python's default is `first_party_roots()`: `weave/plugins` plus `$WEAVE_FIRST_PARTY_ROOTS`.
  - The Rust-only session reads the environment variable.
- **Old grants move.** A grant recorded under a short id moves to the full id of a `local` or `weave` set (`Grants::adopt`), so a project is not asked again.
- **Silk and Veil** are now `publisher = "weave"`, format 1.1 (Silk branch `p6-node-dev`, Veil branch `p2-plugin-manifest`). Weave's bundled suites have no manifest yet: they load through the suite loader, not as plugin sets.
- **Gate: met.**
  - Rust (`weave-plugin/tests/host.rs`):
    - `acme/tools` and `beta/tools` load side by side;
    - a third-party `weave/fake` is refused (`WL323`), while `weave/veil` loads from a first-party root;
    - a short id that names both tools sets is `WL325`, and a unique one resolves;
    - a kind name clash across publishers is still `WL316`;
    - a short-id grant moves to the full id.
  - Python (`tests/test_plugin_host.py`): the same through `PluginHost` and the control API. A session saved with a 1.0 set's kind reopens, and its ghost binds when the set loads again as `acme/saved`. The first-party suite gate loads Silk and Veil as `weave/silk` and `weave/veil` from `WEAVE_FIRST_PARTY_ROOTS`.
- **Suites.** 00, 01 and 11 match the P4 baseline's 18 failures (1,621 passed); in 11 the intermittent F3 test passed. Silk: 834 passed, plus the 3 known collection errors.

### D2 (done): one `weave lint` command over two rule sets

- **The command.** `weave lint PATH...` (the `weave` console script, `weave/__main__.py`), also `python -m weave.lint` and `python -m weave lint`. `weave/lint.py` routes each file by its AST or JSON shape:
  - Qt node classes (the WV node bases, or `@register_node`) go to the WV rules;
  - `NodeDef` classes go to WV, tier 1 and tier 3;
  - `@node` functions go to tiers 1 and 3;
  - a declaration JSON file goes to tier 1;
  - a file with no node is skipped when found in a folder.
- **One record, one status.** `{engine, file, line, col, rule, severity, plugin, kind, location, message, fix}`, as lines, `--json` or `--sarif` (one run, with rules from every engine). Ruff runs once per file. The exit status is 0, 1 or 2 as before, and a path not found is 2.
- **Isolation.** The WV engine is imported only for files that need it. Tier 1 on a Python file imports it, as `weave.sdk check` did (`--no-import` skips that). A file that fails to import is the new rule WL527, so the run never crashes.
- **Renumbered.** Python tier 3 was WL500 to WL506, and those ids collided with tier 1's state-manifest rules WL501 to WL504. In one SARIF file one id must mean one thing, so tier 3 for Python is now WL520 to WL526, beside Rust's WL510 to WL516. A test keeps every id unique across engines.
- **Aliases.** `python -m weave_lint` (node domain), `python -m weave.sdk.lint` and `python -m weave.sdk check` still run and print that they are aliases for one release. The widget rules stay under `python -m weave_lint widget` for now.
- **Gate: met.** `tests/test_weave_lint_cli.py`: one run over a folder holding a Qt node class, an `@node` file and a declaration JSON (plus files with no node) writes one SARIF file with WV, tier 1 and tier 3 results, each on its own file. The `@node` file and the JSON lint with PySide6 and `weave_lint` blocked from import.

### D3 (done): loading a sandboxed WASM kernel from node-dev asks once per build

Settled 2026-10-25: the pin was confirmed as proposed.

- In Silk's node-dev floor, a set whose components are all WASM asks once for each new build digest, with the code shown; reloading the same build does not ask. Native libraries and Python references still ask every time (D77).
- The request offers "always approve this build": a pin on the build's SHA-256, kept with the project's grants, revocable, and void for any other digest. It is never offered for native code.

What was built, in Weave:
- **Pins in the grants record.** `weave_plugin::Grants` keeps, per set (full id), `pins: [{component, sha256, at}]` in `.weave/grants.json`, under the same format `weave-grants 1` (a record without pins writes none, and a pin that does not read is dropped and so asked again). `pin`, `pinned`, `pins`, `unpin`; `revoke` takes the pins with the grants, and `adopt` moves them with a short-id record. A pin grants no capability.
- **`Host::pin(set, component, sha256, at)`** pins only a loaded set's WASM component, and only the build on disk with that digest. Native and Python components are refused: they run with the host's authority. `Host::unpin` and `Host::pins` resolve short ids as D1 does.
- **The scratch set of WASM kernels.** `scratch_wasm` (`SCRATCH_WASM_SET`) holds only WASM components and asks for no capability, so it runs fully sandboxed. `weave_plugin::is_scratch` marks it unreviewed, like `scratch` (`plugins.list`, the kinds' `unreviewed` tag).
- **`weave-control 1.1-draft`** gains `plugins.pins {set?}` (read-only), `plugins.pin {set, component, sha256}` and `plugins.unpin {set, component?, sha256?}`, served by the Python hosts (`PluginHooks` over `PluginHost.pin`/`unpin`/`pins`/`pinned`) and the Rust-only `NativeSession` (`--features plugins`). The MCP adapter does not offer `plugins.pin` as a tool: a pin records a person's answer, and an MCP client is a model. A control client could already load code with `plugins.load`, so `plugins.pin` gives it nothing more; the asker that honours a pin is the one that asked.
- **The SDK's WASM build.** With the `wasm32-wasip2` target installed (`rustup target add wasm32-wasip2`), `weave.sdk.rust.build(crate, "wasm")` builds the scaffolded crate to a component, and `demo-kernels` builds and runs as one.

What was built, in Silk (branch `claude/d3-wasm-pin`, on `p6-node-dev`):
- **`node_dev_build(kind, provider="wasm")`** builds the kernel as a WASM component; the proof is unchanged. Its load goes into `scratch_wasm`, alone; the kernel's Python reference stays in `scratch`.
- **The floor.** For a WASM kernel it works out what the load would start that the Weave does not run yet (`load_plan`: the kernel's build, and the set's other builds when the set starts again). Builds approved earlier in the run or pinned (`plugins.pins`) load without asking; otherwise it asks, with the kernel's code, the sandbox, the builds by digest and the pin offered. Answered `remember="always"`, each build asked about is pinned with `plugins.pin` once it has loaded.
- **The reference enters at the bench.** `node_dev_bench` is on the floor now: when a WASM kernel's reference is not served as published, bringing it into `scratch` asks first (D77, every time, never pinned). A native kernel loads with its reference as before.
- **Promotion** moves a WASM kernel to its set as a WASM component, and `scratch_wasm` is loaded again only when something is left in it. A kind rebuilt for the other provider leaves the other scratch set, so one set owns it.

**Gate: met.**
- Silk (`tests/test_silk_node_dev.py`, through tool dispatch with a scripted person and a headless Weave as a child process):
  - the second load of an unchanged WASM build does not ask, and a rebuild asks again;
  - answered "always approve this build", the rebuild is pinned in the project's grants, and in a new session (a new Weave on the same project, a new run) it loads without asking; a third build asks again, and the pin can be taken back;
  - the same kernel built native asks at every load, "always" or not, nothing native is pinned, and Weave refuses to pin it;
  - a WASM kernel is benched (its reference asked for once) and promoted as WASM.
- Weave: `weave-plugin` (`a_pinned_build_is_one_digest_kept_with_the_grants_and_revocable`, `only_a_loaded_wasm_build_that_is_on_disk_can_be_pinned`), `weave-control` (`a_wasm_build_is_pinned_by_its_digest_in_the_projects_grants`, `--features plugins-wasm`: the SDK's WASM build of `demo-kernels` loads, computes and is pinned in a Rust-only Weave; MCP lists no `plugins_pin`), `tests/test_control_plugins.py` (the same through `PluginHost` and the control API) and `tests/test_sdk_rust.py` (a written crate builds to a WASM component that passes tiers 1 to 3).
- **Suites** (with the Silk submodule checked out, so its tests collect; the base is this branch before D3, run the same way):
  - **00, 01 and 11:** the same failures as the base, no new ones: 8 in 00 and 01, and in 11 those 8 plus the intermittent F3 focus test. The base's 00 run had the same 8 plus F3. 1,838 passed in 00 and 01 (the base: 1,835 in 00) and 1,837 in 11. The 8 are three declaration-lint tests, three node-elision tests, `test_plan_viewer_node` and `test_all_silk_nodes_spawn_and_cleanup` (that one passes alone, on both branches).
  - **Rust:** `weave-plugin` and `weave-control --features plugins-wasm` pass; clippy is clean on both and on `weave-py`.
  - **Silk** (`claude/d3-wasm-pin` against `p6-node-dev`): 912 passed against 909, the 3 new tests, and no failures.

## R6–R10, acceptance in one line each

These now fold into the manifest's steps (see the note at the top): R6 → P1 (met with P1a, 2026-10-19), R7 → P1 (schema, Qt form: met with P1b, 2026-10-19) and P9 (non-Qt renderer), R8 → C1 (met, 2026-10-19), R9 → C2 (met, 2026-10-19, with dynamic definitions from P1a), R10 → P9. The acceptance lines are unchanged and are part of those gates.

- **R6 (met, P1a; see above).** `tests/test_spec_dynamic.py` passes on the engine; `RustGraph.add()` accepts dynamic definitions.
- **R7.**
  - Every converted `NodeDef` exports a control schema: kinds, order, separators, defaults, ranges, choices (met, P1b).
  - `spec_render` builds the Qt form from it (met, P1b).
  - A non-Qt renderer builds the same form; the GPUI mirror proof uses this (P9).
- **R8 (met, C1; see below).**
  - A session saves and restores from `Document` (nodes, wires, layout, groups) byte-stable.
  - Autosave uses `history.revision()` and `in_macro`. As built, it keys off `history.generation()`, which names one state, because a revision is a depth.
- **R9 (C2; see above).**
  - Groups, `Action` controls, `on_finished` and process execution are hosted by the engine and document (met).
  - `RustGraph` refuses nothing a canvas can build (met: dynamic definitions with P1a).
- **R10.** A GPUI window opens a saved graph and edits it through `Document` and `Bindings`; the Qt canvas and the GPUI window can run side by side on one engine.

## Deliberate differences from Python (R3/R4)

- An explicit macro waits for `end_macro`.
- The fence budget is a time without progress (any fence movement or macro growth restarts it), with a hard limit and a three-tick stall guard, not retries × poll interval.
- There is no leak audit: tokens cannot leak.
- A failed undo is put back instead of dropped.
- Values unchanged by an edit record nothing.
- A Qt mirror echoing a programmatic write is suppressed by construction: the writer surface is excluded, rather than blocking signals.
