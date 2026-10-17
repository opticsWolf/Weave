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
| Canvas evaluation (`node/base.py`, `threaded.py`) | Qt worker signals | engine `prepare` / `Job::run` / `finish` + events | R5 |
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

## R5: the canvas on the engine (next)

1. `NodeDataFlow` façade: a canvas node holds an engine handle; `set_dirty`, `evaluate` and the cache forward to the engine.
2. `ThreadedNode` uses `Engine.prepare` → `Job.run` on its worker → `Engine.finish`. The engine fence replaces `_increment_eval_fence` / `_decrement_eval_fence`. `HistoryPump.for_canvas` already counts both while they coexist.
3. Scheduling and repaint from `Engine.take_events()` instead of overriding `set_dirty`.
4. Behind `WEAVE_RUST_UNDO=1`, canvas edit sites call `RustDocument` instead of pushing `QUndoCommand`s:
   - the six command sites in `canvas/commands/*`;
   - `WidgetCore.value_changed` → `RustBindings.write`;
   - `UndoManager.of(canvas)` returns an adapter with the same `undo` / `redo` / `is_dirty` / `mark_clean` / `add_change_listener`.
5. The node panel's mirrors subscribe to `RustBindings` surfaces. `MirrorContract` keeps only `clone` (widget creation) and its view-state parts.

**Acceptance:**
- the existing canvas and undo tests pass with the flag on;
- `_audit_fence_holders` and the fence circuit breaker are deleted under the flag.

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
- The fence budget is a time, not retries × poll interval.
- There is no leak audit: tokens cannot leak.
- A failed undo is put back instead of dropped.
- Values unchanged by an edit record nothing.
- A Qt mirror echoing a programmatic write is suppressed by construction: the writer surface is excluded, rather than blocking signals.
