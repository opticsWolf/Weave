# Session persistence — autosave, the dirty flag, crash recovery

*Implements `docs/HOT_RELOAD_PLAN.md` §3.12 (Phase 5).*

Weave is a framework embedded in a host application, so this is the
half a host has to wire up. Everything below works headlessly except
the three dialogs.

## The one call

```python
from weave.canvas.session import install_session_persistence
from weave.engine.shutdown import install_shutdown_handlers

install_shutdown_handlers(app)          # once, after QApplication
persistence = install_session_persistence(window, canvas)
```

That gives the window four things:

* **Recovery**, offered before this window's own autosave starts — so
  the session being recovered cannot be overwritten by the empty one
  that replaced it.
* **Autosave** of a session snapshot.
* **A modified marker.** Qt renders it from a `[*]` placeholder, so put
  one in the window title (`"Weave — [*]untitled"`); without it the flag
  is still correct, it is simply not shown.
* **A close guard**: closing with unsaved work asks Save / Discard /
  Cancel instead of silently discarding it, which is what Weave did
  before this phase.

Call `persistence.stop()` to unwire it. The pieces are also usable on
their own — `SessionAutosave`, `bind_window_modified`,
`confirm_unsaved_changes`, `install_close_guard`.

## The dirty flag

There was none before this phase. It is **derived, not maintained**:
`UndoManager.push()` is the single funnel every graph mutation passes
through, so

> dirty = the current revision differs from the revision at the last
> save or open

which gets right the case a hand-maintained boolean always gets wrong —
undoing back to the saved state reports *clean* again. Save and open
call `mark_clean()`; nothing else has to remember anything.

| API | |
|---|---|
| `canvas.undo_manager.is_dirty` | the flag |
| `mark_clean()` | "this is what is on disk" — save and open |
| `mark_dirty()` | for state that never reached `push`, e.g. a recovered session |
| `add_change_listener(cb)` | called on every revision or clean-mark move |

Two honest limits: a *merge* into the top command invalidates the clean
mark (the state it pointed at no longer exists), and so does the undo
stack overflowing past it — the same concession `QUndoStack` makes when
an undo limit is set. Both fail towards "dirty".

## The snapshot

One artefact, one writer, one reader, three triggers — autosave,
Phase 6's relaunch, and startup's reader.

* **Where.** `~/.weave/sessions/<session-id>.json`, or
  `$WEAVE_SESSION_DIR`. Never beside the user's file: a sibling
  `.weave.autosave` pollutes a directory the user owns, breaks on
  read-only and synced folders, and turns "recover" into a question
  about a file the user can see and did not create. The session id is
  per *window*, so two open windows never fight over one file.
* **What.** The serializer's own output, the origin path, the dirty
  flag, view state, what wrote it, and `pid` / `written_at` /
  `weave_version` for ownership and staleness. Phase 6's `quarantine`
  and `relaunch_count` fields are already in the payload.
* **When.** Debounced off the dirty signal — 2 s idle, with a 30 s
  ceiling so continuous editing cannot starve the timer. A session
  nobody is touching writes nothing. Never during an open undo macro; a
  snapshot of a half-applied compound edit is worse than no snapshot.
  It does *not* wait for compute — workers change node values, not
  graph structure.
* **How.** Write `.tmp`, then `Path.replace()`, with the previous
  snapshot rotated into a short ring first. The point of the file is
  surviving a process that stops mid-write.

## Detecting a crash

Clean shutdown **deletes** the snapshot, through the `ShutdownRegistry`.
Therefore a snapshot that still exists at startup means the process
that owned it did not shut down cleanly — no heartbeat, no lock file,
no timer. A snapshot whose `pid` is still alive belongs to a running
second window and is skipped.

The one known limit is pid reuse: an unrelated process that inherited
the number makes a genuine crash look live. That is logged rather than
guessed at, because guessing wrong means recovering over a live
window's session.

## Recovery is offered, never performed

Each recoverable session is listed with its file, its age and what wrote
it, and the user picks:

* **Recover** — load the snapshot, keep the dirty mark, leave the file
  on disk untouched.
* **Open the saved file instead** — the last clean state.
* **Discard.**

Recovery never writes to a user file, and declining costs nothing but
the snapshot. After a relaunch it is the same path with the prompt
suppressed: the user asked for the restart, so the answer is implicit
(`offer_recovery(..., snapshot=..., prompt=False)`).

Not preserved, and worth saying plainly: the **undo history** (a
snapshot restores a state, not a past), live Python object state inside
nodes, and in-flight computes — recovery restarts those rather than
resuming them. Snapshots are not version control and are not a backup
of the user's file.

## The shutdown registry

`weave/engine/shutdown.py` generalises the two-tier teardown
`multiprocess_bridge` already proved against Qt: participants register a
`release(timeout)` callable and are called in **reverse registration
order** with a graceful→forceful escalation, from `aboutToQuit` and from
`atexit`. Running is idempotent and one failing participant never
strands the rest.

```python
get_shutdown_registry().register("model server", pool.release,
                                 force=pool.kill, timeout_s=10.0)
```

Phase 6 grows it to cover the process pool and model servers, and calls
it explicitly before spawning a replacement process — overlapping
processes being exactly what it exists to prevent.
