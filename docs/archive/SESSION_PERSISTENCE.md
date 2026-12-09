> **Archive — Qt/Python era.** Retired with the PySide6 tree at tag `legacy-qt-v0.1`; kept as the design record of that tree, not as a guide to today's Rust tree (see [`README.md`](README.md)).

# Session persistence, relaunch, and the programmatic surface

## Part one — autosave, the dirty flag, crash recovery

*Implements `docs/HOT_RELOAD_PLAN.md` §3.12 (Phase 5).*

Weave is a framework embedded in a host application, so this is the
half a host has to wire up. Everything below works headlessly except
the three dialogs.

## The one call

```python
from weave.bootstrap import wire_session

session = wire_session(app, window, canvas, suites=["silk"])
```

That is the whole startup sequence, in the order the pieces require —
shutdown handlers, then the relaunch handoff *or* crash recovery, then
autosave, then the ready handshake — because prose is not a caller and
each of those orderings prevents a specific silent failure (see
`weave/bootstrap.py`).  A host that wants a different policy for one
step calls the underlying functions itself:

```python
from weave.canvas.session import install_session_persistence
from weave.engine.shutdown import install_shutdown_handlers

install_shutdown_handlers(app)          # once, after QApplication
persistence = install_session_persistence(window, canvas)
```

Either way the window gets four things:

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

Call `session.stop()` (or `persistence.stop()`) to unwire it. The pieces are also usable on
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
  flag, the viewport (zoom and the scene point at the centre of the
  view — not the transform or the scrollbars, which would tie the file
  to the window size it was written at), what wrote it, and `pid` /
  `written_at` / `weave_version` for ownership and staleness. Phase 6's `quarantine`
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

**Four owners are on it.**  The worker process pool (`_PoolManager`),
the GGUF model server (`GGUFModelPool`), the shared-memory segments
(`SharedMemoryHandle`) and the task ledger (`_LedgerGate`) register
themselves — each lazily, on first use, and the server once it answers
`/v1/models`.  Three things that were not available while each owned
its own teardown:

* **Ordering.**  Reverse registration order puts both of them ahead of
  the session snapshot, whose deletion is the thing that means "this
  process exited cleanly".  It must not be able to say that while
  workers are still running.
* **Release on the relaunch path**, not only on quit.  A handler wired
  to `aboutToQuit` never ran before a spawn, which is where overlapping
  processes cost double VRAM and an orphaned server.
* **Escalation that reports honestly.**  `release` returns whether
  every worker stopped of its own accord; having to terminate is not a
  clean release, and the pool stays reachable so `force` can still kill
  what is left.

The server used to be reachable only through the loader node's
`cleanup`, so a quit that never deleted the node left a
`llama_cpp.server` holding VRAM and a port with nothing to shut it
down.  `install_shutdown_handlers()` is called by each owner with no
`app`, so the `atexit` tier exists even in a headless process; the
host's own call, with a `QApplication`, still adds the graceful tier.

The other two are on it for reasons of their own.  The **shared-memory
segments** used to register one `atexit` unlink *per segment*, which
accumulated a dead callback — and, through the bound method, a live
handle — for every buffer the process ever created, and ran only at
exit, never before a relaunch spawned the process that would inherit
the names.  One class-level participant unlinks all of them.  Their
order against the pool is deliberately not fought over: `unlink`
removes a *name*, an already-mapped segment keeps working, and at
shutdown nothing is attaching by name any more.

The **task ledger** is the odd one out, because what it releases is not
a resource but a *right*: the right to be this ledger's writer.
`BEGIN IMMEDIATE` and WAL already serialise writers between processes,
but nothing let this process say "no more writes, and the one in flight
has finished" — which is exactly what a relaunch needs before it spawns
a second writer.  `release` closes a process-wide gate and waits out
the write in flight, reporting whether it went quiet; a write attempted
afterwards raises `LedgerClosed`, so the agent sees a refusal through
the channel it already has instead of a half-rendered plan.  There is
no `force`: killing a transaction is the one thing the gate exists to
prevent.

**Two shutdowns, two answers.**  `run(reason=...)` records why the
registry ran before it releases anything, so an owner whose release is
visible to somebody can say the right thing.  "The plan was not
modified" is true of a quit and of a relaunch; only one of them means
the caller should stop.  A relaunch's refusal carries `retryable`, and
the task tools turn it into a reply — `ok=False`, `retryable=true` —
rather than an exception, because an agent has nowhere to put a
traceback and would otherwise abandon a plan over a two-second gap.

**And a shutdown asks before it interrupts.**  A participant may
register a `busy()` probe naming what a release would cut short.
Shutdown never consults it — the process is leaving either way, which
is what the per-participant timeout is for — but the relaunch sequence
does, in its quiesce step, and refuses exactly the way §3.8 already
refuses a restart while a node is computing.  So the refusals that
remain are only for calls that arrive *during* the restart, which is
the case `retryable` describes.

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
same graph, same place in it, unsaved edits intact, marker still set, no
prompt, because the user asked for the restart.  `wire_session` does
both, in that order, and skips the suites the loop guard quarantined.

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

## Part three — a closed dock has to have a way back

The dock layout persists across runs (`weave/dock_persistence.py`), and
it persists closed-ness along with everything else: `"closed": true` in
the blob, honoured on the next restore. That is correct behaviour and it
was also, for a while, a one-way door. The example app's log pane was
closed once, the flag went into `QSettings` under `dock/layout`, every
subsequent start restored it closed, and nothing anywhere in the UI
offered to open it again. The pane was not removed; it was unreachable.

**The rule this establishes: anything that can be closed must be
listed somewhere that is still reachable when it is closed.** For docks
that place is the canvas context menu → **Layouts → Dock Panels**: one
checkable entry per dock panel, checked while it shows. Weave's own
panels (inspectors, then node mirrors) come first; the host docks follow
under their own separator, because Weave creates and destroys its panels
on demand while the host's are fixed furniture that only appears and
disappears. Unchecking hides a panel without closing it (a mirror keeps
its node). The canvas's own dock is never listed.

`PanelCommandsMixin.host_docks()` decides what appears. It takes the
manager's `dock_widgets_map()` and drops two kinds:

* **Inspectors and static node mirrors** (`NodeDockAdapter`) — Weave
  creates and destroys these itself, and the same submenu already has
  Add / Show All / Hide All for them. Listing them twice would give two
  controls with different semantics over one dock.
* **The canvas's own dock**, found by walking up from the view rather
  than matched by title, because the host picks the title and this has
  to be exact. Closing the canvas would close the menu that reopens it.

What is left is the host's furniture — the log pane, and whatever an
embedder docks beside it.

**Re-opening is not just `toggle_view(True)`.** A dock can come back
from a restore *unassigned*: present in `widget_states` as closed, and
absent from the splitter tree entirely, so Lace gives it no dock area.
`_show_dock_widget` handles that case by putting it in a floating
window — reasonable for Lace, surprising for a user who ticked a box in
a menu. `cmd_toggle_host_panel` therefore re-attaches first, to the
dock's `weave_home_area` if the host declared one and the bottom area
otherwise. A dock that still has its area is left exactly where it is.

Hosts declare the home area on the dock, before or after adding it:

```python
log_dock.weave_home_area = DockWidgetArea.bottom
manager.add_dock_widget(DockWidgetArea.bottom, log_dock)
```

It is optional; the fallback is an area either way, never a floating
window.

**Hiding costs nothing.** `LogPane` subscribes to the logger in its
constructor and unsubscribes in `closeEvent`, so the question is whether
closing the dock delivers one. It does not — Lace hides the dock's area
and tab, and Qt does not propagate a close event to children — so the
pane stays subscribed and records everything emitted while it is out of
sight. Re-open it and the intervening records are there. The one limit
is the pane's own ring buffer: `max_lines` defaults to 2 000, and a long
enough hidden stretch will push the oldest lines out of it. `tests/test_host_panel_toggle.py` covers both, and drives the
orphaned case from a layout blob copied out of a real stored layout —
an ordinary close keeps the dock in its area, so that state cannot be
produced by closing the dock and has to be reproduced verbatim.
