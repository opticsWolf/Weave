> **Archive — Qt/Python era.** Retired with the PySide6 tree at tag `legacy-qt-v0.1`; kept as the design record of that tree, not as a guide to today's Rust tree (see [`README.md`](README.md)).

# Intermittent Qt Segfaults in the Test Suite — Findings

*Recorded 2026-07-18, during the Silk ToolSet/permissions feature work.
Investigation status: cause narrowed down and proven **pre-existing**;
root cause not yet fixed. A follow-up task exists for the actual fix.*

> **Resolved 2026-09-01** — see [Resolution](#resolution) at the end.
> **Reopened and resolved again 2026-09-02** — a second, independent
> cause of the same signature; see
> [Second resolution](#second-resolution-2026-09-02).
> The suggested next step 3 (a conftest flush-and-collect barrier) is
> what named the culprit, and the culprit was node removal leaving the
> scene holding a detached subtree.  Everything above is kept as the
> record of how it looked before it was found.

## Symptom

`python -m pytest tests -q` intermittently dies with a hard interpreter
crash (exit 139 / `Windows fatal exception: access violation`) at a rate
of roughly **1 in 5 full-suite runs**. One run was also observed to
**hang** indefinitely instead of crashing. All other runs pass
completely (103 passed, ~16 s).

The crash is not a Python exception — it is a native access violation
reported by the faulthandler, so no pytest failure/traceback appears in
the summary; the process just dies mid-run.

## Crash sites observed

The faulting stack varies between runs, which is itself diagnostic
(memory corruption elsewhere, surfacing wherever Qt touches the broken
state next):

1. **Event pumping inside an interaction test** (most common)
   ```
   File "tests\interaction_harness.py", line 45 in pump
   File "tests\interaction_harness.py", line 132 in make_canvas_and_view
   File "tests\test_widget_interaction.py", line 57 in _plot_scene
   File "tests\test_widget_interaction.py", line 80 in test_A1_plot_pan_does_not_move_node
   ```
   Also seen with the identical pump/make_canvas_and_view frames from
   `tests\test_trace_following.py::test_traces_follow_node_move`.

2. **Node construction in the scheduler tests**
   ```
   File "weave\node\subcomponents.py", line 503 in __init__
   File "weave\node\core.py", line 153 in __init__
   File "weave\node\base.py", line 182 in __init__
   File "tests\test_scheduler.py", line 224 in __init__
   File "tests\test_scheduler.py", line 231 in test_barrier_wait_is_event_driven
   ```

3. **Flaky assertion failure** (once): a single run failed
   `test_widget_interaction.py::test_ctrl_lmb_box_zoom_coexists_with_pan`,
   which then passed 3× in isolation immediately afterwards — likely the
   same underlying instability expressing as a soft failure instead of a
   crash.

4. **Hang** (once): one run without the silk spawn test never finished
   (killed after ~8 min; individual runs normally take ~16 s).

## Evidence timeline

| Experiment | Result |
|---|---|
| Full suite with silk spawn test running **in-process** (spawns + destroys 8 full node widgets without a canvas) | 2 crashes in ~10 runs |
| Full suite with the spawn test **deselected** | 5 clean runs, then 1 hang |
| Full suite with the spawn test **subprocess-isolated** | 1 crash in 4 runs (site: `test_trace_following`) |
| **Baseline: all silk/library work `git stash`ed away** (clean tree at commit `9b06faa`) | **1 crash in 6 runs** — same stack: `interaction_harness.pump` via `test_widget_interaction::test_A1_plot_pan_does_not_move_node` |

The baseline run is the decisive data point: **the crash reproduces on
the untouched tree**, with the exact signature seen alongside the new
work. The silk changes neither introduced it nor measurably worsened it
(rates are within noise at these sample sizes).

Raw logs from the investigation were written to the session scratchpad
(`pytest_base_*.log`, `pytest_stab_*.log`, `pytest_iso_*.log`,
`pytest_nospawn_*.log`); the stack excerpts above are copied from them.

## What made it *worse* (and the mitigation applied)

Spawning and tearing down full node widgets **outside a canvas** in the
same process as the rest of the suite (the original in-process version
of `tests/test_silk_nodes_spawn.py`) roughly doubled the crash rate.
`node.cleanup()` does not synchronously destroy the C++ side: queued
`deleteLater` deletions and helper objects (the reworked file nodes add
a `QFileSystemModel`, whose gatherer thread is a classic offender)
survive the test and are destroyed whenever GC/event processing happens
to run — which can be in the middle of a *later* test's event pump.

Adding `gc.collect()` + `processEvents()` after each teardown reduced
but did not eliminate the interference, so the spawn test now runs in a
**subprocess** (same pattern as the `test_no_qt_imported` guards): the
child takes all lingering Qt state to its grave, and the guard is
deterministic. This restored the suite to its pre-existing baseline
flake rate.

## Hypotheses for the root cause (unverified)

All observations are consistent with *stale C++ state crossing test
boundaries* in the single shared `QApplication`:

- **Queued deletions from a previous test's canvas teardown** being
  flushed by the next test's first `pump()` — the pump crash sites are
  exactly "first event processing after a heavy teardown".
- **Shared singletons holding pointers to destroyed objects**:
  `StyleManager` registrations that are never unregistered,
  the cached proxy `QStyle` (one such bug was already found and fixed in
  `weave/widgetcore/theme_mixin.py` — `QWidget.setStyle()` transfers
  C++ ownership, so destroying a styled widget killed the shared cached
  style; the fix self-heals via `shiboken6.isValid`. The remaining
  crashes may be a sibling of this pattern).
- **`QGraphicsProxyWidget` teardown order**: proxy vs. embedded widget
  destruction racing with queued events.
- The scheduler-test crash during `Node.__init__`
  (`subcomponents.py:503`) suggests the corrupted state is reachable
  from plain node construction too (fonts/palettes/styles), not only
  from canvas pumping.

## Suggested next steps (for the follow-up task)

1. Reproduce in a loop (`for i in 1..10: python -m pytest tests -q`);
   ~1 in 5 runs crashes, so 10 runs almost always shows it.
2. Bisect at test-file granularity: run the interaction tests directly
   after each other candidate file to find which *predecessor* poisons
   them (the crash is in the victim, not the culprit).
3. Add a conftest fixture that, after every test, flushes
   `deleteLater` (`processEvents()` × 2 + `gc.collect()`) and asserts
   `shiboken6.isValid` on the shared singletons (`StyleManager`
   registrees, cached proxy style). An invalid-object assertion will
   name the culprit deterministically instead of crashing later.
4. If a culprit test is found, prefer fixing its teardown (unregister
   from `StyleManager`, explicit `deleteLater` + flush) over isolating
   it; subprocess isolation is the fallback of last resort (as used for
   the node spawn guard).
5. The one observed **hang** deserves a `faulthandler.dump_traceback_later`
   watchdog in conftest while looping, to capture where it sits.

## Current status

- Suite is green (103 passed) in the overwhelming majority of runs.
- The silk node spawn guard is subprocess-isolated and cannot
  contribute to cross-test corruption anymore.
- The underlying pre-existing instability remains and is tracked as a
  separate investigation task.


## Resolution

Two references survived `NodeManager.remove_node`, and between them they
account for every symptom above.

**1. The scheduler's pending queue.** `SceneScheduler._pending` is keyed
by `id()` and holds a *strong* reference.  A node removed while it was
still queued therefore outlived the scene it belonged to.  A stale key
is a correctness hazard on its own: the next object allocated at that
address inherits the entry.  Fixed with `SceneScheduler.cancel()`,
called from `remove_node`.

**2. The scene's reference to the node's children.** `addItem` makes the
binding hold a Python reference to every item that entered the scene,
children included.  `removeItem` gives back only the one it was handed
— the node.  Its ports, header, body and widget host keep pointing at
their node, so the *scene* kept the whole detached subtree alive, and
the scene and the node were then freed as a single reference cycle.
Whichever half the collector cleared first left the other deleting a C++
object that was already gone.  `NodeManager._release_binding_refs` hands
each child back individually — a no-op for Qt, since they left with
their parent, but the reference goes.

### Why it looked like this

* **Why the site wandered.** The free happened whenever the generational
  collector next ran, which is at an arbitrary allocation — including
  one inside a Qt call on an unrelated node.  An exception raised while
  the collector is running is a fatal error, not a test failure, so the
  crash landed in whichever test was unlucky.  "The crash is in the
  victim, not the culprit" (next step 2 above) was exactly right.
* **Why teardown-heavy tests made it worse.** More removed nodes, more
  dangling subtrees, more chances for the pass to land badly.
* **Why `gc.collect()` + `processEvents()` helped but did not fix it.**
  It moved most frees to a quiet point; it could not stop the cyclic
  free itself from clearing the two halves in the wrong order.

### What shipped

* `SceneScheduler.cancel()` and its call in `NodeManager.remove_node`.
* `NodeManager._release_binding_refs`.
* `tests/conftest.py`: the barrier from next step 3, kept — it drains
  the event loop and collects between tests, so a regression of this
  class fails where it happens instead of somewhere else.
* Two smaller teardown fixes found on the way: `geometry_mixin`'s
  deferred passes now survive the node's C++ half going away before the
  25 ms timer fires, and the plugin dry run releases probes with
  `cleanup()` only — `deleteLater()` scheduled a second delete of an
  object Python owns.

The full suite has since run green repeatedly (346 passed, exit 0),
including the interaction and scheduler tests that used to be the usual
victims.  The subprocess isolation of `tests/test_silk_nodes_spawn.py`
is left as it is: it is a good guard on its own merits.


## Second resolution (2026-09-02)

The signature came back: `pytest tests -q` aborted in the conftest
barrier at the end of `test_hot_reload.py`, in roughly three runs out of
four, and never when that file ran alone.  It reproduced on a clean
checkout, so it was again pre-existing rather than new.

### What it was

**Scenes accumulate; the pile is freed at once.**  Instrumenting the
barrier with `gc.DEBUG_COLLECTABLE` and counting live objects per test
showed a `Canvas` surviving every test that used one — 1, 2, 3, 4 live
scenes at successive setups of that file — and then ten
`ReloadableNode`s, four scenes and their whole subtrees appearing in a
single collection at the last teardown.  Each scene is one large cycle
(scene ↔ undo manager ↔ orchestrator ↔ router ↔ detached node
subtrees), so nothing frees at the moment the test that owned it ends.

One scene's worth is survivable.  Ten modules' worth, freed in one
unordered cyclic pass, is not — which is exactly why the file passed
alone and died only after ten other modules had run.  "The crash is in
the victim, not the culprit" held again: the culprit is every canvas
test, and the victim is whoever runs last.

### The product bug underneath

Making the scene die deterministically turned the crash into a plain
test error, which named a real bug:

```
weave/canvas/undo_manager.py:645: in _exit_quiescence
    self.wire_existing_nodes()
RuntimeError: libshiboken: Internal C++ object (Canvas) already deleted.
```

`UndoManager` schedules six deferred callbacks with bare
`QTimer.singleShot(0, self._method)`.  A bare single-shot is owned by
nobody the scene can take with it, so each one survives the scene it was
scheduled for and fires afterwards regardless — and then touches
`self._canvas`.  In a test that surfaces as an error; in an application
it is a window closed while a restore is still settling, and if the
collector happens to be running when it raises, it is fatal rather than
catchable.  This is the same shape as the `geometry_mixin` fix in the
first resolution.

### What shipped

* `UndoManager._canvas_alive()`, checked at the top of all six deferred
  callbacks (`_do_fence_wakeup`, `_try_close_macro`,
  `_finish_restore_ui_only`, `_try_finish_restore`,
  `_restore_final_check`, `_exit_quiescence`).
* `tests/conftest.py`: the barrier now destroys the C++ half of every
  `Canvas` still alive after a test, then any nodes that outlived their
  scene, before draining and collecting.  Wrappers collected later are
  already invalid, which shiboken handles, instead of each racing its
  own C++ object to the free.  Safe from an autouse fixture because
  autouse fixtures are set up first and therefore finalise last.
* No test file changed: a scene alive at the barrier is by definition
  one no test still needs.

The walk costs a `gc.get_objects()` per test — about 25 s across the
full suite — which is the price of the pile never forming.

Full suite: 417 passed, repeatedly, in one process.
