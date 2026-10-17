# Untangling Weave from PySide6: the Rust plan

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
| Canvas evaluation (`node/base.py`, `threaded.py`) | Qt worker signals | engine `prepare` / `Job::run` / `finish` + events | R5b–c |
| Canvas commands (`undo_commands.py`) | act on `QGraphicsItem`s | `document` ops recorded by the same history | R5d |
| Dynamic structure (`spec/structure.py`) | Qt port objects | engine: add/remove/retype ports, parking | R6 |
| Control layout (`widgetcore/spec_render`) | built as Qt forms | a control schema from `NodeDef` that any renderer reads | R7 |
| Session, layout, recovery (`canvas/session.py`, `serializer.py`) | scene walk | `document` snapshot + history revision | R8 |
| Groups, actions, `on_finished`, process execution | Qt objects | engine/document | R9 |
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
- A forced close (fence budget spent) still runs `_audit_fence_holders`: canvas workers count the Qt fence by hand until R5b.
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

**Still open (with R5b–c).** Scope the wait to the edit's own cascade: tokens carry the edit that caused them, so an unrelated long compute no longer holds anyone's undo.

### R5b–R5e (next)

1. **R5b.** `ThreadedNode` uses `Engine.prepare` → `Job.run` on its worker → `Engine.finish`; the engine fence replaces `_increment_eval_fence` / `_decrement_eval_fence`. `_eval_fence()` adds `Engine.fence_count()`; `_audit_fence_holders` goes once no node counts by hand.
2. **R5c.** `NodeDataFlow` façade: a canvas node holds an engine handle; `set_dirty`, `evaluate` and the cache forward to the engine; scheduling and repaint come from `Engine.take_events()`.
3. **R5d.** Commands become `weave_core::document` ops: `WidgetValueCommand` → `SetParam`, connections → `Connect`/`Disconnect`, add/remove → `AddNode`/`RemoveNode`, geometry → `SetMeta`. `RustUndoManager` then records ops instead of Python objects, and `WidgetCore.value_changed` → `RustBindings.write`.
4. **R5e.** The node panel's mirrors subscribe to `RustBindings` surfaces. `MirrorContract` keeps only `clone` (widget creation) and its view-state parts.

**Acceptance for R5 as a whole:**
- the existing canvas and undo tests pass with the flag on (R5a: met);
- `_audit_fence_holders` and the fence circuit breaker are deleted under the flag (R5b).

## R6–R10, acceptance in one line each

- **R6.** `tests/test_spec_dynamic.py` passes on the engine; `RustGraph.add()` accepts dynamic definitions.
- **R7.**
  - Every converted `NodeDef` exports a control schema: kinds, order, separators, defaults, ranges, choices.
  - `spec_render` builds the Qt form from it.
  - A non-Qt renderer builds the same form; the GPUI mirror proof uses this.
- **R8.**
  - A session saves and restores from `Document` (nodes, wires, layout, groups) byte-stable.
  - Autosave uses `history.revision()` and `in_macro`.
- **R9.**
  - Groups, `Action` controls, `on_finished` and process execution are hosted by the engine and document.
  - `RustGraph` refuses nothing a canvas can build.
- **R10.** A GPUI window opens a saved graph and edits it through `Document` and `Bindings`; the Qt canvas and the GPUI window can run side by side on one engine.

## Deliberate differences from Python (R3/R4)

- An explicit macro waits for `end_macro`.
- The fence budget is a time without progress (any fence movement or macro growth restarts it), with a hard limit and a three-tick stall guard, not retries × poll interval.
- There is no leak audit: tokens cannot leak.
- A failed undo is put back instead of dropped.
- Values unchanged by an edit record nothing.
- A Qt mirror echoing a programmatic write is suppressed by construction: the writer surface is excluded, rather than blocking signals.
