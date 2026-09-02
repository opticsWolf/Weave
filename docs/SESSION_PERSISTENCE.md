# Session persistence, relaunch, and the programmatic surface

## Part one — autosave, the dirty flag, crash recovery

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

---

## Part two — relaunch and the programmatic surface

*Implements §3.10 and §3.11 (Phase 6).*

## Every verb returns a report

`load_suite`, `reload_suite`, `list_suites` and `validate_suite` all
return a `SuiteReport` (or, for `list_suites`, plain dicts) that
serialises to JSON: per-outcome names, the note a person reads, and on
failure both the short reason **and the traceback text**. A caller that
has to scrape the log has no error handling.

```python
report = validate_suite("my_nodes")
if not report.ok:
    print(report.to_json())          # tracebacks included
```

## Reload is a capability, not ambient authority

`load_suite`/`reload_suite` take an optional `capability`. `None` means
the host itself — an in-process call that never crossed a plugin
boundary. A plugin-facing surface always passes a handle, and one that
does not name the suite refuses before importing anything.

```python
from weave.engine.capability import for_suite, for_suites, HOST

for_suite("my_nodes")                        # itself, and nothing else
for_suites(["my_nodes", "helpers"], holder="my_nodes")
```

`for_suites` drops builtin suites the holder does not own, with a
warning: a
shipped plugin is code the user did not choose to make replaceable by
someone else's plugin. Without handles, "hot reload" quietly becomes
"any plugin can replace any other plugin's classes at runtime".

## Main-thread affinity is checked

`reload_suite_into_session` asserts it is on the thread that owns the
scene and raises otherwise. A wrong-thread call does not fail where it
is made — it corrupts the scene and surfaces in an unrelated paint
event. Callers on worker threads must marshal.

## Validation runs out of process

```bash
python -m weave.tools.validate_suite my_nodes --json
```

A dry run still *executes* the candidate's top-level code in this
process. For a human reloading their own plugin that is fine; for
machine-authored code it is not, because top-level code can segfault Qt,
hang or hold handles — and a validation step that can kill the session
is not validation. `validate_suite(name)` runs that command under a
timeout and turns a report, a crash and a hang into the same
`SuiteReport`. A suite that takes the interpreter down comes back as a
*finding*, not an exception.

## Relaunch

Reload deliberately cannot touch `weave/` itself, so a core change means
a restart. `relaunch_session(canvas, reason)` makes that supported, in
this order, each step preventing a specific failure:

1. **Quiesce** — refused while a node computes or an interaction is in
   flight.
2. **Snapshot** — §3.12's artefact with `reason: "relaunch"`. The
   handoff is not the user's file: unsaved edits travel *inside* it and
   the dirty marker travels with them.
3. **Validate** — a suite that fails is quarantined in the handoff
   rather than allowed to block the restart, which is often the very
   thing that would fix it.
4. **Release** — every `ShutdownRegistry` participant, before anything
   else starts.
5. **Spawn and handshake** — bounded. A child that dies on startup
   leaves the old session **alive**, with the exit code and whatever it
   wrote. Nothing is discarded; the outcome names the handoff.
6. **Exit** — only after the child says it is up.

The child calls `report_ready()` once its window exists (not at import
time, which would report success for a process about to fail while
building its UI), and `recover_from_handoff(canvas)` to come back —
same graph, unsaved edits intact, marker still set, no prompt, because
the user asked for the restart.

**The loop guard is not optional.** The handoff counts relaunches;
`LOOP_LIMIT` of them within `LOOP_WINDOW_S` means the next start is a
loop, not a workflow. `recover_from_handoff` then returns the session
*with* `choice.quarantine` naming the suites this start must not load.
A host that ignores it will loop. Without the guard, auto-load plus one
crashing plugin is an application that cannot boot, whose only remedy is
hand-editing JSON.

**Who may trigger it.** A human, always. `request_relaunch(reason)`
returns `"queued"` and never blocks — a relaunch destroys the calling
thread, and a mid-run relaunch has no coherent semantics. Weave owns the
queue and the confirmation; `cmd_restart_weave` is the confirmed path.

One honest limit: release happens before spawn, as it must, so a
session kept alive by a *failed* spawn has already let go of its pools
and servers. It still holds the graph — which is what matters — but it
is a session to save from and restart, and the outcome says so.
