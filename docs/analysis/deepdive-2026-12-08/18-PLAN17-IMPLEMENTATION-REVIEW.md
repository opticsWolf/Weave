# 18 — Plan 17 implementation review (Weave 0.2.5, Silk 0.5.5)

This report reviews what was built against [17-PERFECTION-AND-UNTANGLING-PLAN.md](17-PERFECTION-AND-UNTANGLING-PLAN.md) and its amendments (AM-1…AM-35). It covers the Wave A fixes for report 16 (R1–R13) and the Wave B/C untangling refactors. CodeRadar was used to compare the code before and after, with a focus on tangled ("spaghetti") structures.

## 1. Scope and method

| Repo | Before (report 16) | After (this report) | Diff |
|---|---|---|---|
| Weave | `5f0d980` (0.2.4) | `6cb92fe` (tag `v0.2.5`) | 52 files, +10,756 / −7,202 |
| Silk | `b549c2d` (0.5.4) | `752130e` (tag `v0.5.5`, = `main` = `dev_rustify`) | 42 files, +2,150 / −1,133 |

- Both refs were copied with `git archive` into a scratch folder and indexed there. The main checkouts were only read with git.
- CodeRadar commands run on both snapshots: `init`, `get-smells`, `find-clones --max-groups 500`, and a `query` over all functions. The same commands had been run on the before refs for report 16.
- Two custom scripts were added, because CodeRadar scores types one file at a time:
  - `cr_spaghetti.py` adds up each type's methods across files and lists hubs, file-level cycles and file pairs that call each other both ways.
  - `win_coupling.py` is new. It counts every GPUI function that can reach the whole `WeaveWindow`, by any route:
    - as a method on it,
    - through a `&mut WeaveWindow` parameter,
    - or through a "carrier" struct that only holds `&mut WeaveWindow`.
- Every finding below was confirmed by reading the code.
- Targeted tests were run on both snapshots (§9).

## 2. Summary

**The fixes (Wave A) are good.**
- R1, the log-rotation race from report 16, is fixed properly: an advisory lock is held from the check through the wait for the owner, and a tail now follows its own file across a rotation.
- R2, R6, R10, R12 and both R13s are fixed, each with a test. R7 is mostly fixed. R9 and R11 are resolved with documentation.
- The Weave control socket now has three protections against a client that stops reading:
  - a 60 s write timeout,
  - an abort flag,
  - a reader that polls every 100 ms.
- R12 (the view-event fallthrough) is fixed with a named list and a test.

**The untangling (Waves B/C) is about half real and half relabelling.**
- *Real progress:*
  - Silk's clone count fell from 11 to 2.
  - `OkfDaemonManager` and the Silk god class are gone.
  - Weave's critical-complexity functions fell from 46 to 35.
  - Weave has no file-level call cycles left (2 → 0).
  - Several large functions became small, for example `form::field` (complexity 38 → 1), `astar` (25 → 6), `Host::load_one` (21 → 6) and the subway routing driver (18 → 4).
  - Inspector, menu, group dialog and minimap became real components. They own their state and only see what they are given.
- *Relabelling:* the headline "`WeaveWindow` 336 → 75 methods" mostly moved methods off the type without cutting their reach.
  - 224 GPUI functions can still reach the whole window, down from 314: a 29 % cut, not 78 %.
  - 80 of them sit on two carrier structs, `CanvasRenderer` and `CanvasController`, which are just `{ w: &'a mut WeaveWindow }`.
  - 69 more are free or associated functions that take `&mut WeaveWindow`.
  - Plan 17 global rule 1 forbids exactly this pattern.
  - Silk has the same pattern in `ModelCaller { lp: &'a mut AgentLoop }`.
- **The `Engine` split moved the work, not the interface.**
  - `Engine` still has all 129 public methods; they are now one-line forwarders in `engine/mod.rs`.
  - The work went into a new `Scheduler` type: 43 methods, total complexity 196. CodeRadar flags it as a new brain method.
- **Long parameter lists grew** (High 34 → 38, Medium 58 → 69). They grew in the places where state was split out but the callers still pass the pieces in: GPUI 20 → 33 and `weave-core` 5 → 10.

**Tests.**
- Silk's targeted suites all pass (1,297 tests).
- Weave's have 3 failures.
  - Two come from a real, pre-existing bug (N13, High): `weave-dev` writes a `weave = ">=0.1, <0.2"` range into every plugin it scaffolds or compiles, so Weave 0.2.x refuses to load them.
  - One is a flaky close on the TCP control socket (N14), likely made more visible by the new abortable reader.

**Release gates.**
- Silk `v0.5.5` sits on a green CI run. The tag was moved to the green commit `752130e`.
- Weave `v0.2.5` has no CI result at all: every GitHub Actions job is refused for billing. AM-4 and R4 therefore stay open for Weave.

## 3. Status of report-16 findings (R1–R13)

| ID | Finding (report 16) | Status | Notes |
|---|---|---|---|
| R1 | Rotation at start moved a *live* owner's log aside | **Fixed** | See §4.1. Three Low/nit residuals remain. |
| R2 | The Q2 regression test (1.8 s stall) could not fail on the old code | **Fixed** | The 1.8 s test stays, but now asserts `DEFAULT_WRITE_TIMEOUT == 60 s` and that the stall really happened. A new test, `a_tcp_peer_that_stops_reading_past_the_write_timeout_backstop_is_reaped`, uses a 300 ms injected timeout. This is the "injectable timeout" fix report 16 suggested. |
| R3 | `end()` was unchanged and its doc named a non-existent `abort_write` | **Fixed** | `abort_write: Arc<AtomicBool>` now exists. It is set by `end()` and by give-up, checked before each line, and set by the writer as it exits. The doc now matches the code. |
| R4 | Weave v0.2.3 / v0.2.4 were tagged with no CI | **Silk fixed / Weave open** | See §8. Weave v0.2.5 is the third release in a row with no CI verdict. |
| R5 | Removing `SO_SNDTIMEO` let a detached TCP writer live forever | **Fixed** | `TcpConfig.write_timeout` defaults to 60 s (`DEFAULT_WRITE_TIMEOUT`) and zero is refused. A `TimedOut` or `WouldBlock` write error ends the connection. The reader polls every 100 ms with `WSAPoll`/`poll` and returns EOF once aborted, so neither thread outlives `end()`. |
| R6 | A stale token file was handled differently in GPUI and Silk; Silk's doc described the old order | **Fixed** | A named token file that holds no token is now an error. This changes a public signature (`control_token -> Result<Option<String>, String>`). The doc reads "explicit → FILE → TOKEN". Nit: Silk checks `!path.is_empty()` but GPUI `main.rs:191` checks `!p.trim().is_empty()`, so a value of only spaces still behaves differently. |
| R7 | Rotation was checked only at start; `Tail` read by path | **Mostly fixed** | `Tail` now follows its own file by id across a rotation (test `a_tail_follows_its_own_file_across_a_rotation`). An owner that runs a long time still never rotates its own log; this is now documented (§4.1 #2). |
| R8 | Q7 leftovers: old `control-<pid>.token` files; macOS host name changes | **Fixed / documented** | Legacy token files are swept only when they are more than 24 h old **and** their pid is dead (`sweep_tokens_with`, `legacy_token_pid`). The macOS `gethostname` caveat is documented at `server.rs:1591`, not solved. |
| R9 | Joining the local writer could block a server that serves both pipes and TCP | **Fixed (doc)** | `attach` now documents it, as report 16 suggested. |
| R10 | Program lookup walked Silk's PATH, not the child's | **Fixed** | Two new public functions, `spawn_program_with_path` and `spawn_std_program_with_path`, plus `ChildSpec::child_path()` and a test. Nit: a `ChildSpec` whose cleaned environment has no PATH at all falls back to Silk's PATH. |
| R11 | Wave 5 removed `Worker`'s public attributes | **Resolved by documentation** | The module and class docs now state the API: `Worker(defs, inp, out).run()`, `REVISION`, `HOOKS`; `instances`, `lock`, `frames` and `compute()` are named as gone on purpose. No aliases were added. A changelog line would still help plugin authors who used them. |
| R12 | `apply_view_event`'s catch-all set `relaunch_requested` | **Fixed** | `VIEW_EVENT_KINDS` is routed explicitly; any other kind hits `debug_assert!`, and there is a test. In release builds an unknown kind is ignored, which is correct. |
| R13 (Weave) | `center_when_settled` changed state during render | **Fixed** | The canvas's prepaint now schedules `CanvasController::center_when_settled` with `cx.defer`, so it runs after the frame. Nit N11. |
| R13 (Silk) | A slot removed by reconcile dropped its waiters with no reason | **Fixed** | `close_session(slot, reason)` sends `Closed`; covered by `a_reconciled_away_slot_closes_its_waiter_with_a_reason`. |

## 4. Wave A: details

### 4.1 Silk log rotation (R1)

New file `crates/silk-okf/src/log_tail.rs`, and new `crates/silk-okf/src/handshake.rs` (425 lines):

- **The lock:** a lock file `<db>.serve.err.lock` that is never deleted. It is locked with `LockFileEx(FAIL_IMMEDIATELY)` on Windows and `flock(LOCK_NB)` on Unix.
- **Rotation needs the lock:** `rotate_if_due(file, _held: &RotationLock)` can only be called while holding it, and `open_stderr` no longer rotates.
- **The tail tracks its file by identity:** `Tail::of` records a file id (`(dev, ino)` on Unix, `(volume serial, file index)` on Windows). `Tail::open` tries the path first and then `<file>.1`, and keeps whichever matches that id.
- **`StartHandshake::run`** keeps the lock until `wait_for_owner` returns, so an owner that is still starting cannot have its log rotated underneath it.
- **`daemon::start`** is now just `StartHandshake::prepare(..).run()` followed by `attach_record`. The 425-line handshake is a separate, testable unit; this also resolves the `OkfDaemonManager` god class.

Residual issues:

| # | Severity | Issue |
|---|---|---|
| 1 | Low | When the wait gives up (`Waiting::TimedOut`), the lock is released even though the slow child may still be starting and has not yet written its record. A later start then finds no owner and may rotate the log the slow child has open. Its tail still follows the file by id, so no output is lost. The rotated `.1` file does take the child's early output with it. Fix: on timeout, keep the lock until the child is known to be dead or recorded, or skip rotation while a `serve` process for this database is alive. |
| 2 | Low (documented) | An owner that runs a long time writes to its log without limit until the next start finds the database idle. The doc says so. A size cap inside the owner would close it. |
| 3 | Nit | On ReFS / Dev Drive volumes, the 64-bit file index from `GetFileInformationByHandle` is not guaranteed to be unique. `GetFileInformationByHandleEx(FileIdInfo)` returns the 128-bit id. |

### 4.2 Weave control socket (R2, R3, R5, R8, R9)

All in `crates/weave-control/src/server.rs`.

- **Three layers of protection:**
  - the 60 s `SO_SNDTIMEO` write timeout is a backstop;
  - the `abort_write` flag stops the writer between lines;
  - the reader polls every 100 ms and sees the abort.
  These layers are correctly independent. A `TimedOut` or `WouldBlock` write error ends the connection and is logged.
- **Nit:** when the accept loop fails to *set* the write timeout, it shuts the socket without logging anything. One `eprintln!` would make this diagnosable.
- **Nit:** the reader now polls every 100 ms for every connection. That costs nothing for the few connections this server has, but the reason should be a comment at `READ_POLL`, so nobody "optimises" it back into a blocking read.
- **Maintenance:** `attach` is now the most complex function in the crate (complexity 22, 171 lines, 8 parameters). The reader, writer and abort wiring could become a `Connection` struct with `spawn_reader` / `spawn_writer` methods.

### 4.3 Test-helper path fix (AM-13)

- **What was fixed:** `weave-provider/tests/common/mod.rs` and `weave-control/tests/native_plugins.rs` each gained an identical `fn plain(path)` that removes the `\\?\` prefix (the `VerbatimDisk` form Windows uses for canonical paths) by string manipulation.
- **What was missed:**
  - `weave-lint-rust/tests/cli.rs` still has the same pattern, so AM-13 is only partly done.
  - The two copies should be one shared test-support helper; the `dunce` crate already does this correctly.
- **A suite that never ran:** `native_plugins.rs` also changed its plugin version range from `weave = ">=0.1, <0.2"` to `">=0.1"`. This suite therefore failed with WL305 from 0.2.0 until now, which nobody noticed because its failure looked like the path bug. That is evidence for AM-4: suites that are not in CI rot silently.

## 5. New findings

| # | Severity | Where | Finding |
|---|---|---|---|
| N1 | Medium (structure) | `apps/weave-gpui/src/canvas_pane.rs:81`, `:94` | `CanvasRenderer<'a> { w: &'a mut WeaveWindow }` and `CanvasController<'a>` are carrier structs. Their 80 methods can do anything a `WeaveWindow` method could. This is the fake decomposition that Plan 17 global rule 1 forbids. `CanvasRenderer` alone has 60 methods, total complexity 186 and 1,880 lines, so the window's largest concern just moved one hop away. |
| N2 | Medium (structure) | `apps/weave-gpui/src/dock.rs` | `DockHost` owns the dock state (55 methods), but its doc says panel and layout commands are "associated functions over the window (`DockHost::sync_dock(win, ..)`)". 44 functions in `dock.rs` take `&mut WeaveWindow`. |
| N3 | Medium (structure) | `apps/weave-gpui/src/menu_run.rs` | 21 free functions take `&mut WeaveWindow`. The *read* side of the menu (`MenuSnapshot<'a>`, `MenuBar<'a>`) is a clean snapshot; the *run* side is not. |
| N4 | Medium (structure) | `crates/weave-core/src/engine/` | `Engine { topo, pub types, sched }` keeps all 129 public methods in `mod.rs` (1,442 lines) as forwarders; the files beside it have no `pub fn`. `Scheduler` (43 methods, total complexity 196) is a **new** High brain method. The ≤ 65-method gate was not met; this is AM-19 option (a). `types` is a `pub` field, so callers can reach past the facade. |
| N5 | Medium (structure) | Silk `silk-core/src/agent_loop/model_call.rs:27` | `ModelCaller<'a> { lp: &'a mut AgentLoop }`: 16 functions with 31 uses of `self.lp.`, the same carrier pattern as N1. `RunEmitter<'a>` beside it is fine, because it holds only the sink it needs. |
| N6 | Low (structure) | Silk `silk-models/src/onnx/` | `OnnxSidecarManager` is now a thin facade (meets ≤ 18). The work moved into `SidecarSupervisor` (38 methods, total complexity 110). `BinaryDiscovery` is a new High brain method (total complexity 27, one method of complexity 17). This is acceptable, but the supervisor is the next type to split. |
| N7 | Low | Silk `silk-nodes/src/kinds/agent.rs` | `AgentKernel` grew from 45 to 48 methods (total complexity 134) when it gained `execute_run` and `enum DeliveryMode`. It is moving the wrong way for the plan's agent work. |
| N8 | Low | `crates/weave-view/src/subway.rs:394-422` | New clone: `block_h_edges` and `block_v_edges` are the same code with x and y swapped. One function taking `(major, minor)` axes would replace both. |
| N9 | Low | `apps/weave-gpui/src/edit_buffer.rs:313/336/480`, `crates/weave-core/src/document.rs:814/845`, `pulse.rs:42` vs `node.rs:56` | B2 said it removed these duplicates, but they are still reported. The `edit_buffer` three-way clone is small: the shared `text_and_focus` helper exists, only the getter wrappers repeat. The `document.rs` pair is real. |
| N10 | Low | `crates/weave-silk/src/control.rs::call_with` | It was kept as the dispatch hub (complexity 20, fan-out 18) per AM-17, and now has a parity test. This was the intended outcome; it is listed so it is not mistaken for missed work. |
| N11 | Nit | `apps/weave-gpui/src/dock.rs:1721` | `center_when_settled` calls `cx.notify()` until the canvas size is the same on two frames. If the canvas is painted at zero size (for example a collapsed centre split), every frame schedules another one, so the app repaints continuously until the size becomes non-zero. Stop retrying while the size is zero, or give up after N frames. |
| N12 | Nit | `sdk/python/.../component.py`, `lint.py` | The `_ComputeCall` and `_LintCtx` parameter objects cut parameter lists (for example, `_compute` went from 8 parameters to 1). They are frozen-dataclass style and read well. No issue; listed for completeness of A4. |
| N13 | **High** (pre-existing since 0.2.0) | `crates/weave-dev/src/compile/build.rs:427`, `lang.rs:155`, `lib.rs:185` | Everything `weave-dev` generates declares `weave = ">=0.1, <0.2"`: compiled sets and the scaffold templates for each language and for native plugins. Weave has been 0.2.x since 0.2.0, so the loader refuses every such plugin with WL305. In practice, a plugin made with `weave-dev new` or `weave-dev compile` does not load into the Weave it was made for. Three things hid this: <br>• `weave-dev conform` does not check the declared range against the running Weave, so the conformance step passes; <br>• the `native_plugins.rs` fix in this release changed the **test's** manifest to `">=0.1"` instead of fixing the generator; <br>• `weave-dev` is not tested in CI. <br>**Fix:** generate the range from `env!("CARGO_PKG_VERSION")` (for example `>=0.2, <0.3`) in one helper used by all three sites; make `conform` report WL305 against its own version; update the fixtures (`classify/tests.rs:145`, `tests/compile.rs:605`). |
| N14 | Low (flaky test, possible regression) | `crates/weave-control/src/server.rs:1168-1196`, `SocketReader` | When a line is over the cap, the reader reads `max + 2` bytes, sends the refusal and stops, leaving the rest of the line unread in the socket. Once the writer has sent the refusal it sets `abort_write`, so the new `SocketReader` ends at once and the socket is closed while unread bytes remain. On Windows that sends a reset (RST) instead of a normal close (FIN). The test saw `10054` once under load. A client can also lose a reply that was not yet read when a reset arrives, which undermines the N16 promise that a refused client is told why. **Fix:** after a refusal, drain and discard input for a short bounded time (for example up to 64 KiB or 200 ms) before closing, or `shutdown(Write)` first and then drain until EOF. |

## 6. CodeRadar before and after

### 6.1 Smells (counts by rule and severity)

| Rule / severity | Weave before → after | Silk before → after |
|---|---|---|
| god-class Medium | 0 → 0 | **1 → 0** |
| brain-method Critical | 1 → 1 | 0 → 0 |
| brain-method High | 17 → **18** (+`Scheduler`) | 6 → **7** (+`BinaryDiscovery`) |
| high-cyclomatic-complexity Critical | **46 → 35** | 5 → 5 |
| high-cyclomatic-complexity High | 196 → 192 | 108 → 107 |
| long-method High | **68 → 53** | 21 → 21 |
| deep-nesting High | **40 → 35** | 6 → 6 |
| excessive-returns High | 13 → 11 | 6 → 6 |
| long-parameter-list High | 34 → **38** | 8 → 8 |
| long-parameter-list Medium | 58 → **69** | 24 → 24 |
| long-parameter-list Info | 96 → **122** | 45 → 47 |
| data-class Medium | 17 → 18 | — |

The long-parameter-list growth (High + Medium) is concentrated where state was split but callers still pass the pieces in: `apps/weave-gpui` 20 → 33 and `crates/weave-core` 5 → 10.

### 6.2 Hotspot functions from Plan 17

| Function | Before: complexity / lines / params | After | Verdict |
|---|---|---|---|
| `weave-view form::field` | 38 / 145 / 1 | 1 / 30 / 1 | Real split |
| `subway RouteCtx::astar` | 25 / 127 / 2 | 6 / 30 / 2 | Real split |
| `subway compute_subway_routes_with_stats_internal` | 18 / 222 / 3 | 4 / 25 / 3 | Real split |
| `subway compute_inflations` | 13 / 58 / 2 | 3 / 18 / 2 | Real split |
| `weave-plugin Host::load_one` | 21 / 184 / 4 | 6 / 57 / 4 | Real split |
| `CanvasView::pointer_down` | 21 / 90 / 3 | 1 / 2 / 3 | Real split (into `canvas/gesture.rs`) |
| `weave-dev lang::check` | 26 / 133 / 3 | 6 / 8 / 3 | Real split (per language) |
| `menu.rs WeaveWindow::menu_rows` | 23 / 196 / 1 | gone → `MenuSnapshot` | Real component |
| `menu.rs field_rows` | 25 / 86 / 5 | 1 / 19 / 5 (on `MenuSnapshot`) | Real component |
| `menu.rs WeaveWindow::run_action` | 23 / 57 / 2 | 4 / 8 / 3 (`menu_run.rs`, free function taking `&mut WeaveWindow`) | Smaller, still has the whole window |
| `inspector_pane field_row` | 24 / 166 / 6 | 8 / 39 / **7** (`InspectorPanel`) | Real component; one more parameter |
| `inspector_pane panel_body` | 23 / 162 / 3 | 5 / 45 / **5** (`InspectorPanel`) | Real component |
| `group_dialog_element` | 16 / 270 / 1 | gone → `GroupDialog` entity | Real component |
| `dock.rs surface` | 2 / 51 / 2 | 4 / **114** / 2 (on `CanvasRenderer`) | Grew; carrier |
| `weave-silk control::call_with` | 20 / 22 / 4 | 20 / 22 / 4 | Kept by design (AM-17) |
| `weave-control server::attach` | 20 / 142 / 7 | **22 / 171 / 8** | Grew (R3/R5/R8 wiring) |
| `sdk/python component._compute` | 10 / 24 / 8 | 10 / 23 / 1 | Parameter object |

### 6.3 Clones

| Repo | Before | After | Notes |
|---|---|---|---|
| Weave | 6 | 7 | New: `subway.rs` h/v edge blocking (N8). Still present: `document.rs:814/845`, `pulse.rs` / `node.rs`, the `edit_buffer.rs` three-way clone. The C SDK template clones are intentional and not counted as debt. |
| Silk | 11 | **2** | Only the `cfg(test)` loaders and `fake-mcp-server` remain, so the target is met. |

## 7. Spaghetti analysis

### 7.1 Largest types, summed across files

**Weave (after):**

| Type | Methods | Files | Total complexity | Lines | Before |
|---|---|---|---|---|---|
| `Engine` | 131 | 1 | 140 | 387 | facade; WMC was 453 in report 07 |
| `WeaveWindow` | 75 | 5 | 190 | 1,140 | **336 methods, WMC 1,134** |
| `CanvasView<C>` | 69 | 1 | 155 | 797 | 86 methods, WMC 308 |
| `Document` | 65 | 2 | 185 | 937 | |
| `CanvasRenderer<'_>` | 60 | 2 | 186 | 1,880 | new (carrier) |
| `DockHost` | 55 | 1 | 130 | 749 | new |
| `History<O>` | 51 | 1 | 93 | 351 | |
| `Scheduler` | 43 | 1 | **196** | 896 | new (brain method) |
| `InspectorPanel` | 38 | 1 | 151 | 1,066 | new (real component) |
| `ProcessBackend` | 31 | 1 | 108 | 418 | |

**Silk (after):**

| Type | Methods | Total complexity | Lines | Notes |
|---|---|---|---|---|
| `AgentKernel` | 48 | 134 | 686 | was 45 methods |
| `Ops` (okf) | 46 | 49 | 127 | thin wrappers, fine |
| `SidecarSupervisor` | 38 | 110 | 580 | new; took over from `OnnxSidecarManager` |
| `Sandbox` | 31 | 78 | 328 | |
| `SilkRuntime` | 27 | 90 | 637 | |
| `AgentLoop` | 25 (2 files) | 71 | 436 | **was 43 methods, WMC 132** (+ `ModelCaller` carrier, N5) |

### 7.2 How much of the GPUI code can reach the whole window

From `win_coupling.py`. "Window method" means a method on `WeaveWindow`. "Takes the window" means a function with a `&mut WeaveWindow` parameter. "Carrier method" means a method on `CanvasRenderer` or `CanvasController`.

| File | Before: window methods | After: window methods | After: takes the window | After: carrier methods |
|---|---|---|---|---|
| `canvas_pane.rs` | 60 | 0 | 2 | 60 |
| `dock.rs` | 76 | 0 | 44 | 20 |
| `inspector_pane.rs` | 53 | — (now `InspectorPanel`, decoupled) | — | — |
| `menu.rs` | 29 | 0 | 2 | 0 |
| `menu_run.rs` | — | 0 | 21 | 0 |
| `edit_buffer.rs` | 22 | 17 | 0 | 0 |
| `group_dialog.rs` | 14 | — (now `GroupDialog` entity) | — | — |
| `map.rs` | 9 | — (now `Minimap` + `MapView`) | — | — |
| `lib.rs` | 18 | 25 | 0 | 0 |
| `file.rs` | 20 | 20 | 0 | 0 |
| `app_shell.rs` / `title.rs` | 13 | 13 | 0 | 0 |
| **Total** | **314** | **75** | **69** | **80** |

- **Functions that can reach the whole window:** 314 → **224**, down 90 (−29 %).
- **Where the real cut came from:** almost all of it is inspector, menu read side, group dialog and minimap, which now get only what they need (`InspectorCtx<'a>`, `MenuSnapshot<'a>`, `MapView<'a>`, a `WeakEntity` emitter).
- **The rest moved without changing their reach:** 149 of the 239 functions that left `WeaveWindow` can still reach the whole window by another route.

To make the 75-method gate mean something, measure "can reach the whole window ≤ 75" rather than "methods on `WeaveWindow` ≤ 75". Then turn the carriers into the same snapshot-plus-emitter shape that inspector and menu already use:
- `CanvasRenderer` gets a read-only `CanvasScene<'a>` (canvas, theme, cards, selection);
- `CanvasController` gets `&mut CanvasView` plus an emitter for window-level effects;
- the `menu_run.rs` functions become `MenuCommand` values that the window applies in one place.

### 7.3 Hubs, cycles and calls both ways between files

- **Weave hubs** (fan-out ≥ 12 and complexity ≥ 9):
  - `call_with` (by design),
  - `Reduction.compute`,
  - `emit_project`,
  - `analyze`,
  - `Document.apply`,
  - `drive_graph`,
  - `RangeND.build`.

  `lang::check` and the subway routing driver have left the list.
- **Weave cycles:** file-level call cycles within a crate went from **2 → 0**. No file pairs call each other both ways.
- **Silk:** no cycles, and one hub, `web.rs::extract_document` (fan-out 14, complexity 12).

## 8. Plan 17 gates and CI

| Gate | Status |
|---|---|
| `WeaveWindow` ≤ 75 methods | **Met on paper only.** 224 functions can still reach the window (§7.2). |
| `Engine` ≤ 65 methods | **Not met.** 131 forwarders (AM-19 option a). |
| No god classes, counted across files | **Not met** in spirit. CodeRadar's god-class rule finds 0 in both repos, but `Scheduler`, `Document`, `CanvasRenderer` and `InspectorPanel` would cross the threshold if it counted across files. |
| `OnnxSidecarManager` ≤ 18 | **Met** (the work moved to `SidecarSupervisor`). |
| No file-level call cycles (SCC = 0) | **Met** in both repos. |
| Clones: Silk ≤ 3, Weave only intentional | **Silk met; Weave not met** (N8, N9). |
| AM-31: commit the spaghetti script | **Not done.** No `tools/coderadar` file is in the diff. |
| AM-28: Weave pins Silk v0.5.5 and re-copies contracts | **Done** (`cb1d3ee`). The lock resolves `silk-* v0.5.5 … #752130eb`, the same commit reviewed here. |
| R4 / AM-4: tags only on green CI | **Silk:** `v0.5.5` (tag object `e1a4b95`) points at `752130e`, whose `rust` run passed on `main` and `dev_rustify` (2026-12-10, about 19 min). Three red runs came before it: missing X11/fontconfig packages, a path in a test, and the okfgraph pin step. Each was fixed (AM-4 apt step added to `rust.yml`; `--weave weave-src/Cargo.lock` passed to `xtask pins`). **Weave:** every `checks` job for `v0.2.5` was refused ("recent account payments have failed or your spending limit needs to be increased"); `rust-ci` and `release` are queued. `v0.2.4` was also red. **Weave has had no CI verdict for two releases.** |

## 9. Tests run on the snapshots

All runs were on the scratch snapshots, each with its own temporary target directory (deleted afterwards). The `weave-contracts` contracts were taken from the Weave checkout.

| Run | Result |
|---|---|
| Silk: `silk-okf`, `silk-tools`, `silk-sandbox`, `silk-mcp`, `silk-models`, `silk-core`, `silk-nodes` | **1,297 passed, 0 failed**, 19 ignored (53 test binaries) |
| Weave: `weave-control`, `weave-host`, `weave-core`, `weave-view`, `weave-plugin`, `weave-dev`, `weave-silk` | **551 passed, 3 failed** |
| Weave: `weave-provider` `component_tool`, `conform`, `function`, `native` (the suites hit by the `\\?\` path bug) | **26 passed, 0 failed**. The AM-13 `plain()` fix works; the LNK1181 from report 16 is gone. |

The three failures:

1. **`weave-dev` `compile_m7::a_node_target_passes_conformance_and_loads_back`** and **`a_wasm_node_target_passes_conformance_and_loads_back`**.
   - **Error:** `node.add Spectrum: no factory can build class "Spectrum"`.
   - **Repeatable:** yes, every run.
   - **Cause:** the manifest the compiler writes declares `weave = ">=0.1, <0.2"` (`crates/weave-dev/src/compile/build.rs:427`), so Weave 0.2.5 refuses the set with WL305 and the node is never registered. See N13; this is a product bug, not a test bug.
2. **`weave-control` `control::tcp_enforces_per_line_max_bytes_and_invalid_utf8`**.
   - **Error:** `the connection did not close: … (os error 10054)`, a connection reset where the test expected a clean close.
   - **Repeatable:** no. It failed once, under the full parallel run; 5 runs of the test alone and 3 runs of the whole suite passed.
   - **Earlier runs:** it passed in report 16's run, and the test is identical in both snapshots.
   - See N14.

## 10. Suggested order

1. **Fix N13 first.** `weave-dev` generates plugins that the current Weave refuses to load. It is a few lines, plus a `conform` check so it cannot come back.
2. **Restore Weave CI** (billing) and run `rust-ci` on `v0.2.5` before cutting 0.2.6. Until it runs, the local results in §9 are the only evidence.
3. **Finish AM-13:**
   - fix `weave-lint-rust/tests/cli.rs`;
   - move `plain()` into one shared test helper, or use `dunce`;
   - add `weave-dev`, `native_plugins` and the provider suites to CI so a WL305-style break (N13) cannot hide again.
4. **Turn the carriers into components (N1–N3, N5).** Change the window gate to "can reach the whole window ≤ 75" and track it with `win_coupling.py` committed per AM-31. Do `CanvasRenderer` first: it is the largest (60 methods, 1,880 lines) and is a renderer, so a read-only scene snapshot fits it naturally.
5. **Split `Scheduler`** (N4), for example into ready-queue / run bookkeeping / cancellation. Decide whether `Engine` keeps its 129 forwarders (accept AM-19 option a and drop the ≤ 65 gate), or whether callers move to `engine.topology()` / `engine.scheduler()` handles.
6. **Small items:**
   - draining input before closing a refused socket (N14);
   - the R1 timeout residual (§4.1 #1);
   - `center_when_settled` repainting at zero size (N11);
   - the `subway` h/v clone (N8) and the `document.rs` clone (N9);
   - logging when setting the write timeout fails (§4.2);
   - the whitespace token parity nit (R6).
7. **Watch the growth:** `AgentKernel` (N7), `SidecarSupervisor` (N6) and the long-parameter-list counts. Run CodeRadar on every release and gate on these numbers, not only on method counts.

## Appendix: scratch artefacts

All under `C:\Users\Main\AppData\Local\Temp\claude\05071bd3347af081\c9ff900b-3fdf-461a-99f8-ed686a0e0fa5\scratchpad\r6\`:

- **Snapshots:**
  - `weave\` — Weave `6cb92fe`
  - `silk\` — Silk `752130e`
- **Diffs against report 16's refs:** `weave.diff`, `silk.diff`
- **CodeRadar output, in `cr\`:**
  - `smells-*.json`, `clones-*.json`, `fns-*.json` — after
  - `base-*.json` — before
  - `*-smells.txt`, `*-clones.txt`, `spag-*.txt` — summaries
- **Scripts:**
  - `win_coupling.py` — window-coupling count
  - `hotspots.py` — hotspot before/after
- **Test logs:** `weave-test.log`, `silk-test.log`
