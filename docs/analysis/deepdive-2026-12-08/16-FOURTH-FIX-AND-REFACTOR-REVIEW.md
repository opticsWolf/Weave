# 16 — Review of the fixes for review 14 and the CodeRadar refactor (plan 15)

**Scope.** This reviews two sets of commits:

- the fixes for [14-THIRD-FIX-REVIEW.md](14-THIRD-FIX-REVIEW.md);
- the refactor waves that [15-CODERADAR-REFACTOR-PLAN.md](15-CODERADAR-REFACTOR-PLAN.md) drove.

Both repos are pushed and tagged.

- **Weave** `16ba02b..5f0d980` (tags `v0.2.3`, `v0.2.4`):
  - `71a9f4f`: fixes for review 14 (Q1–Q3, Q6–Q8, Q10–Q11), pins Silk `v0.5.3`, release 0.2.3
  - `bd6b6e7`: Wave 3 W1+W2, complexity decomposition (view, core, dev, plugin)
  - `17881e5`: Wave 1 C1–C3, clone dedupe (provider, silk, array, stdlib, control)
  - `48f86b7`: Wave 5 P1, Python SDK (`Worker`, `lint_source`, `world`)
  - `d26a030`: Wave 4 G1–G3, GPUI (`surface`, `menu_run`, canvas and inspector decomposition)
  - `5f0d980`: release 0.2.4, pins Silk `v0.5.4`
- **Silk** `f202c77..b549c2d` (tags `v0.5.3`, `v0.5.4`):
  - `3dba89e`: fixes for review 14 (Q3, Q4, Q5, Q9), release 0.5.3
  - `5eb888f`: split `onnx.rs` into `onnx/{mod,types,discovery,client,supervisor}`
  - `493cc21`: split `agent_loop` into `config/events/model_call`
  - `86b9023`: split `validate::walk`, `search::search`, `list_directory`'s walk
  - `fb28fc8`: okf stderr tail moves to `log_tail.rs`; `start` is split
  - `c0a710f`: Wave 1 C4/C5 clone dedupe
  - `742d677`: supervisor command handlers; `format_event` split
  - `93aa72b`: `knowledge_graph::plan` flattened; spec structs
  - `b549c2d`: release 0.5.4

**Method**

- Read the fix diffs in full. Read the refactor diffs function by function and compared each extracted helper with the code it replaced.
- Built scratch copies of four snapshots: Weave `5f0d980` and `71a9f4f`, Silk `b549c2d` and `3dba89e`. Also re-used the 0.2.2 build from review 14.
- **CodeRadar** (`C:\Users\Main\.venv\Scripts\coderadar.exe`):
  - Ran `init` on each scratch snapshot, before and after the refactor.
  - Ran `get-smells`, `find-clones` and `query 'functions select …'` with JSON output.
  - Post-processed the results into a spaghetti view:
    - methods per type, summed across files (CodeRadar's god-class rule scores per file and cannot see this);
    - hub functions, with high fan-out and high CC together;
    - file-level call cycles, as strongly connected components (SCCs);
    - ping-pong file pairs that call each other both ways.
- Probes, all scratch-only, never added to either repo:
  - `probe_stdio.py` against the 0.2.4 `weave-control` (Q1).
  - The 0.2.3 Q2 regression test, copied verbatim and run against the **0.2.2** server.
  - A `silk-okf` unit probe: rotate `serve.err.log` while an "owner" handle still has it open (Q5).
- Ran the affected tests locally on Windows. See [§8](#8-tests-run).

**Severity** uses the same scale as 11–14.

---

## 1. Summary

**Fixes**

- **Q1 is properly fixed.** The stdio reply-loss probe now gets 3/3, 40/40 and **400/400** replies, with exit 0. A real test was added.
- **Q6, Q10 and Q11 are fixed.** **Q2 and Q3 are fixed in substance.**
- **Q2's regression test is ineffective.** It passes against the 0.2.2 server, which had the bug, so it cannot catch a return of the bug.
- **Q8 is marked fixed but was not touched.** The `end()` doc now describes an `abort_write` that does not exist.

**Silk**

- **Q5 brought a new bug (R1).**
  - Rotation runs on *every* start, including a start that is refused because another process already owns the database.
  - The new doc says a rename "fails harmlessly" on Windows while the owner holds the file. The probe shows the rename **succeeds**.
  - The live owner then keeps writing to `serve.err.log.1`, which is never rotated again. The handshake tail reads the new, empty file.
- **CI is still red on both repos.**
  - Weave: GitHub billing, as before. **v0.2.3 and v0.2.4 were tagged with no CI and no release artefacts.**
  - Silk: now fails at clippy, for want of `fontconfig.pc`. Silk's own `coverage.yml` documents the fix, but it was not applied to `rust.yml`.

**Refactor**

- Every extracted helper I compared behaves the same as before. I found no behavioural regression.
- The CodeRadar counts drop clearly:
  - Weave: critical CC 61 → 46; ≥0.9 clone groups 18 → 6.
  - Silk: critical god-class 2 → 0; critical CC 11 → 5; clone groups 19 → 11.
- **The main remaining structural problem is one the per-file metrics hide.**
  - `WeaveWindow` grew from 267 to **336 methods across 11 files** (WMC 1134, 7,760 LOC) and holds 38 fields.
  - Wave 4 "decomposed" the GUI by adding more methods to the same struct, not by extracting components.
  - It is now the single largest spaghetti hub in either repo (§6.2).

| | Count |
|---|---|
| Findings from 14 fully fixed | 5 (Q1, Q4, Q6, Q10, Q11) |
| Fixed with gaps (test, doc or a second half open) | 5 (Q2, Q3, Q5, Q7, Q9) |
| Claimed fixed, not fixed | 1 (Q8) |
| New findings | 13 (R1–R13): 2 Medium, 6 Low, 5 Nit |

---

## 2. Status of review 14's findings

| # | Topic | Status | Notes |
|---|---|---|---|
| Q1 | stdio replies lost when the client closes stdin first | **Fixed, verified** | `Server::end` joins the writer unconditionally for `Transport::Local`. Probe: 400/400 replies, exit 0. New test `stdio_client_that_closes_stdin_before_reading_gets_every_reply` (`weave-host/tests/bin.rs`) passes. Nit in R9. |
| Q2 | stalled TCP subscriber dropped by `SO_SNDTIMEO` | **Fixed; test ineffective** | `WRITE_TIMEOUT` was removed. The new test cannot detect the regression (R2). The removal has a side effect (R5). |
| Q3 | token resolution order differs between Weave and Silk | **Mostly fixed** | The server ignores `WEAVE_CONTROL_TOKEN_FILE`. Silk now reads the file first. Divergence for a stale file and a stale module doc remain (R6). |
| Q4 | Silk clippy `needless_bool` | **Fixed** | — |
| Q5 | `Tail` cut and unbounded stderr log | **Cut fixed; rotation adds R1** | The cut now applies only when `begin > from`, and there is a test. Rotation at 4 MiB is new and wrong for a live owner (R1); see also R7. |
| Q6 | startup banner says something the server does not enforce | **Fixed** | `TokenSource::{Disabled, Flag, FlagFile, Env, GeneratedFile}` with `banner()`. |
| Q7 | per-pid token files / hostname label | **Partly** | `gethostname` is now called through FFI on Unix. Old `control-<pid>.token` files are still never swept. A macOS hostname can change with DHCP, so the label can change between launches (nit). |
| Q8 | TCP `end()` grace logic | **Not fixed** | The code is unchanged. The doc at `server.rs:625-626` says "`abort_write` is set", but no such item exists; a grep finds only this doc line (R3). |
| Q9 | `in_directory` matches too loosely | **Half fixed** | Only the exact name, or `.exe` on Windows, matches now. The "Silk's PATH, not the child's" half is open (R10). |
| Q10 | `set_var` in a library test | **Fixed** | `launch_token_with(env closure)`. |
| Q11 | `needs_resync` silently defaulted | **Fixed** | It is now a required trait method. The `Recorded` and `ArrayDisplay` wrappers forward it. |

---

## 3. New findings: fixes

### R1 — Rotation at start moves a *live* owner's log aside; its output then goes to `.1` *(Medium, verified)*

**Where**

- `silk-okf/src/log_tail.rs:33-36` and `:48-53`: `open_stderr` renames `serve.err.log` to `.1` once it reaches 4 MiB.
- `silk-okf/src/daemon.rs:265`: `start` always calls `open_stderr`.

**The doc claim**

> Rename never truncates an open file descriptor on Unix, and on Windows fails harmlessly if a running owner still [holds it]

**What actually happens**

- `start` runs before it knows whether it will own the database. The comment at `daemon.rs:261-264` says so itself: "a start can be *refused* — another process owns the database … and that owner is still writing this very file."
- Rust's `std::fs::File` opens files with `FILE_SHARE_DELETE` on Windows, so `MoveFileEx` **succeeds** while the owner has the file open.
- The probe confirms it. It creates a 4 MiB + 10 B log, keeps an append handle open as the "owner", calls `open_stderr`, then writes a line through the owner's handle:

  ```
  REVIEW16 from=0 rotated_exists=true owner_line_in_rotated=true
  ```

**Consequences, on both Unix and Windows** (Unix renames always succeed, and the fd follows the inode)

1. **The refused start reads the wrong file.** Its `Tail` (`daemon.rs:272`) reads the new, empty `serve.err.log`, while the owner keeps writing to `.1`. Every error the owner reports during the handshake is invisible. The `StartTimeout`/`ServeFailed` details (`daemon.rs:293-298`) come back empty. This is exactly the diagnostic path P5 and Q5 were meant to fix.
2. **`.1` grows without bound.** Rotation only ever looks at the base file. A long-running owner that was rotated keeps appending to `.1` for its whole life, so the log is unbounded again.
3. **The next rotation loses the live log.** On Unix, a later start renames a new 4 MiB base file over `.1` while the owner still writes to the old `.1` inode. The owner's output then goes to an unlinked file and is lost. On Windows the replace of an open `.1` fails, so the base file is never rotated again.

**Fix.** Rotate only when this process becomes the owner, or when no owner holds the lock: do it after `Waiting::Record` for our own `child_pid`, or under the database lock. Alternatively, let the owner rotate its own stderr. Also correct the doc.

**Test.** The probe above, as a real test: rotation while a second handle is open must not move that handle's writes.

### R2 — Q2's regression test cannot fail on the old code *(Low, verified)*

**Where:** `weave-control/tests/control.rs:3177-3180`, `a_tcp_subscriber_that_stalls_past_the_write_timeout_stays_connected`.

**Problems**

- The subscriber stalls for **1.8 s**. The 0.2.2 `WRITE_TIMEOUT` it guards against was **5 s**, so the stall never exceeds the timeout it is named after.
- The comment says the timeout was "500 ms". That is `WRITER_GRACE`, not the old write timeout.

**Check.** I copied the test verbatim into a 0.2.2 build (`review16_q2.rs`). It **passes** there: ok, 3.90 s. It would not catch Q2 coming back.

**Fix**

- Stall longer than the old timeout, for example 6–8 s as the review-14 probe did. Or make the timeout injectable and test against a short value.
- Correct the comment.

### R3 — Q8 reported fixed; the TCP `end()` is unchanged and its doc names a non-existent `abort_write` *(Low)*

**Where:** `server.rs:625-646`.

- The code still does: `finished_writing(WRITER_GRACE)`, then shutdown, then `finished_writing(WRITER_EXIT)`, then detach. This is the review-14 behaviour.
- The doc comment was rewritten to say "`abort_write` is set and the socket is shut so a stalled writer wakes". No `abort_write` exists anywhere in the crate.
- Either implement what the doc says, or revert the doc. The Q8 entry in the fix commit message is wrong.

### R4 — Weave v0.2.3 and v0.2.4 tagged with no CI and no artefacts *(Medium, process)*

- Every job in the Weave runs on these commits is blocked by GitHub billing (for example run `48430912196`).
- The v0.2.3 release run `48409469834` has 3 jobs blocked by billing and macOS "not acquired".
- The two tags therefore have **no** tested build on any platform and no published binaries.
- Two releases in a row carried a large refactor (Waves 1–5), touching GPUI, core, view and the SDK, with only local Windows testing behind them.

### R5 — Removing `SO_SNDTIMEO` lets a detached TCP writer live forever *(Low)*

- With no write timeout, a writer blocked on a peer that stopped reading wakes only when `end()` shuts the socket down.
- If that peer has half-closed and never reads, a blocked `send` on Winsock does not reliably return after `shutdown(Write)`.
- `end()` then detaches the writer after `WRITER_EXIT` (100 ms). The thread and socket stay alive, and the `max_connections` slot has already been released.
- Each such peer leaks one thread and one socket. This needs an authenticated peer, so it is not a remote denial-of-service, but a misbehaving tool could accumulate them.
- **Fix.** Keep a long `SO_SNDTIMEO` as a backstop, for example 60 s, well above any legitimate stall. Or close the socket handle, not just shut it down, after `WRITER_EXIT`.

### R6 — Token order: stale file diverges; Silk doc describes the old order *(Low)*

- **Stale or missing file.** Weave GPUI treats a `WEAVE_CONTROL_TOKEN_FILE` that is set but unreadable as an error (`apps/weave-gpui/src/main.rs`, test near line 446). Silk's `control_token` silently falls back to `WEAVE_CONTROL_TOKEN`. The same environment authenticates differently depending on the client.
- **Stale doc.** `silk-tools/src/weave.rs:20-22` still documents "the explicit one, else `WEAVE_CONTROL_TOKEN`, else the file", which is the pre-fix order.
- **Ambiguous test doc.** `silk-tools/tests/weave_tcp.rs:95-96` does not say which source wins.
- No launcher passes the file variable to a server today, so nothing breaks yet.

### R7 — Rotation is checked only at start; `Tail` reads by path *(Nit)*

- An owner that runs for weeks never rotates its own log. Combined with R1, `.1` is the file that grows.
- `Tail` re-opens by path. If a concurrent start rotates the file between `open_stderr` and `Tail::read`, `from` is an offset into the wrong file. Narrow window.

### R8 — Q7 leftovers *(Nit)*

- Old `control-<pid>.token` files from crashed or killed sessions are never swept.
- The `gethostname` label on macOS can change between launches (DHCP), so a token written under one name is not found under the next.

### R9 — Local writer join can block a mixed server *(Nit)*

- `Server::end` now joins the Local writer unconditionally.
- A library user who serves `attach()` pipes and TCP in the *same* server loop would have that loop block on a slow pipe reader.
- Neither binary does this (each serves stdio *or* TCP), so this is only worth a doc line on `attach`.

### R10 — Q9's second half still open *(Low, carried)*

`in_directory` now matches correctly. The resolution still walks **Silk's** `PATH`, not the `PATH` the child will be launched with, so a sandboxed child's effective binary can differ from the one that was checked.

---

## 4. New findings: refactor

### R11 — Wave 5 removed `Worker`'s public attributes despite "no public API change" *(Low)*

- `48f86b7` (the commit says "Generated by Mistral Vibe") splits the Python `Worker` into `_Channel`, `_Residents`, `_serve_*` and an `_OPS` table.
- The serve logic is equivalent, and the 22 SDK tests pass.
- But `Worker.instances`, `.lock`, `.frames` and `.compute()` are gone, although the commit claims no public API change.
- Nothing in either repo uses them. Out-of-tree plugin authors who poked at `Worker` would break. Either note it in the changelog or keep thin read-only aliases for a release.

### R12 — `apply_view_event`'s catch-all sets `relaunch_requested` *(Nit)*

- In the `graph.rs` stale split (`StaleBatch` + `apply_*`), `apply_view_event` ends in `_ => { relaunch_requested = true }`.
- This matches the old code, but now that the match lives in a helper, any new `ViewEvent` variant silently triggers a relaunch instead of failing to compile.
- List the variants explicitly.

### R13 — Pre-existing, made visible by the refactor *(Nit)*

- **`center_when_settled` mutates during render.** `surface` (now 52 LOC) calls it from render, and it mutates window state. This predates the refactor (base `dock.rs:1423`), but `surface` is now short enough that it stands out.
- **`waiting` dropped with no error.** In the silk-mcp supervisor `handle_*` split, a slot removed by reconcile has its `waiting` senders dropped without a `Closed` error. Callers see a channel hang-up rather than a reason. This was unchanged by the split.

### Equivalence checks (no finding)

| Refactor | Checked against | Result |
|---|---|---|
| `graph.rs` stale → `StaleBatch` + `apply_*` | base `stale` | equivalent (R12 nit) |
| `scheduler.rs` finish → `apply_compute_effects`, `commit_result`, `reshape_finished`, `run_on_finished`, `fail_node`, `resolve_port_input` | base `finish` | equivalent |
| GPUI `menu_run` → `menu_run_*` returning `close_after` | base `menu_run` | equivalent |
| GPUI `surface` | base `surface` | equivalent |
| Python `Worker` | base `Worker` | equivalent behaviour (R11 API) |
| okf `settle_start` / `attach_holder` / `spawn_owner` / `serve_args` / `Exit::reap` | base `start` | equivalent; `self.inner.options` is the same object |
| silk-mcp supervisor `handle_*` | base `run` loop | equivalent |
| silk-tools `search.rs` → `run_search` / `walker` / `Hits` | base `search` | equivalent |
| Silk onnx split | base `onnx.rs` | moves only |

---

## 5. CodeRadar: before and after

### 5.1 Smell counts

**Weave** (`71a9f4f` → `5f0d980`)

| Rule | Severity | Before | After |
|---|---|---:|---:|
| god-class | High | 1 | **0** |
| brain-method | Critical | 2 | 1 |
| brain-method | High | 17 | 17 |
| high-cyclomatic-complexity | Critical | 61 | **46** |
| high-cyclomatic-complexity | High | 197 | 196 |
| long-method | High | 84 | **68** |
| long-method | Medium | 246 | 252 |
| deep-nesting | High | 48 | 40 |
| excessive-returns | High | 16 | 13 |
| long-parameter-list | High / Medium / Info | 35 / 50 / 80 | 34 / 58 / 96 |

**Silk** (`3dba89e` → `b549c2d`)

| Rule | Severity | Before | After |
|---|---|---:|---:|
| god-class | Critical | 2 | **0** |
| god-class | Medium | 1 | 1 (`OkfDaemonManager`, WMC 55) |
| brain-method | High | 9 | 6 |
| high-cyclomatic-complexity | Critical | 11 | **5** |
| long-method | High | 30 | **21** |
| deep-nesting | High | 9 | 6 |
| excessive-returns | High | 9 | 6 |
| long-parameter-list | High / Medium / Info | 12 / 19 / 41 | 8 / 24 / 45 |

**Reading the counts**

- The critical and high buckets fall, and the medium and info buckets grow slightly. That is the expected signature of extraction: big functions become several medium ones, and parameters that used to be locals now pass through helper signatures.
- The growth in long parameter lists is the visible cost. Examples:
  - `component.py::_compute` takes 8 parameters.
  - Each `lint_source` helper takes 5–6 parameters that only carry the same context down (tramp data). A small context struct or object would remove them.

### 5.2 Plan 15 targets

**Met.** `stale`, `assign_lanes`, `nudge_overlaps`, `apply_shape`, `finish`, `gather_inputs`, `analyze`, `classify_node`, `resolve`, `surface` (52 LOC), `menu_run` (CC 10), `nodes`, `group_element`, `item_view_for`, `node_field`, `lint_source`, `Worker`, `lease_on`, `call_model`, `walk`, `search`, `format_event`, `handle` (CC 11), `plan`, the descriptor params.

**Missed or untouched**

| Item | Now | Plan |
|---|---|---|
| `OkfDaemonManager` | WMC 55 (Medium god-class) | < 45 |
| C3: `edit_buffer.rs:419 / 597 / 742` | 3 near-identical copies remain | dedupe |
| C5 second pair: `hook_popover.rs:188-197` vs `model_picker.rs:174-183` | still cloned | dedupe |
| `UnaryMath.compute` | CC 42, Critical brain-method | non-goal (accepted) |

### 5.3 Hotspots still standing

| Function | Metric |
|---|---|
| `weave-view/src/form.rs::field` | CC 38 |
| `weave-view/src/subway.rs::RouteCtx.astar` | CC 25 |
| `weave-view/src/subway.rs::compute_subway_routes_with_stats_internal` | 223 LOC, fan-out 12 |
| `weave-view/src/…::compute_inflations` | nesting depth 7 |
| GPUI `menu.rs::WeaveWindow.menu_rows` | CC 23, depth 6, 197 LOC |
| GPUI `menu.rs::WeaveWindow.field_rows` | CC 25 |
| GPUI `menu.rs::WeaveWindow.run_action` | CC 23 |
| GPUI `inspector_pane.rs::WeaveWindow.field_row` | CC 24 |
| GPUI `inspector_pane.rs::WeaveWindow.panel_body` | CC 23 |
| GPUI `port_elements` | depth 7 |
| GPUI `group_dialog_element` | 271 LOC |
| `weave-plugin/src/lib.rs::Host.load_one` | 185 LOC, CC 21 |

One false positive: `classify.rs::builtin_row` scores nesting depth 8, but it is a flat `else if` chain.

### 5.4 Clones (similarity ≥ 0.9)

**Weave: 18 → 6 groups.** Remaining:

- `edit_buffer.rs:419 / 597 / 742`, three copies (plan C3).
- `document.rs:814` vs `:845`.
- `weave-control pulse.rs:42` vs `weave-core node.rs:56`.
- The C template vs its example. This one is intentional.

**Silk: 19 → 11 groups.** Remaining:

- `hook_popover.rs:188-197` vs `model_picker.rs:174-183` (plan C5).
- A 4-way clone across `endpoint`, `mcp_aggregator`, `model` and `model_endpoint`, around lines 143–173. This is the largest one left, and an obvious candidate for one shared settings-row helper.
- A 3-way clone across `converter_settings`, `task` and `worker`.
- `gguf_loader` vs `hf_download`.
- `gguf_pool` vs `pool_monitor`.
- `tool_tree` vs `whitelist`.
- `silk-onnx-serve` `models.rs`; `vram.rs`.
- The loader clones at lines 180–212 are `cfg(test)` (from line 107). Acceptable.

---

## 6. Spaghetti structures

CodeRadar's smell rules score one file at a time, and a Rust `impl` block can be spread over many files. So for this report I also aggregated every method by its owning type across files, and built the cross-file call graph from `query 'functions select …'`.

Thresholds:

- a hub function has internal fan-out ≥ 12 and CC ≥ 8;
- a file cycle is an SCC of ≥ 2 files;
- a ping-pong pair calls both ways at least once.

### 6.1 Types by method count (summed across files)

**Weave**

| Type | Methods | Files | WMC | LOC | Before (0.2.3) |
|---|---:|---:|---:|---:|---|
| **`WeaveWindow`** (apps/weave-gpui) | **336** | 11 | **1134** | 7,760 | 267 methods, WMC 1099, 7,861 LOC |
| `Engine` (weave-core) | 169 | 5 | 436 | 1,838 | 159 methods |
| `CanvasView<C>` (weave-view) | 86 | 1 | 308 | 1,459 | — |
| `Document` (weave-core) | 65 | 2 | 185 | 937 | — |
| `History<O>` (weave-core) | 51 | 1 | 93 | 351 | — |
| `Control` (sdk/rust) | 45 | 1 | 64 | 254 | — |
| `ProcessBackend` (weave-provider) | 31 | 1 | 108 | 418 | — |

**Silk**

| Type | Methods | Files | WMC |
|---|---:|---:|---:|
| `OnnxSidecarManager` | 50 | 4 | 152 |
| `AgentKernel` | 45 | 1 | 132 |
| `AgentLoop` | 43 | 3 | 132 |
| `SilkRuntime` | — | 1 | 90 |

### 6.2 `WeaveWindow`: the god struct the metrics miss

`WeaveWindow`'s methods are spread over 11 files:

| File | Methods |
|---|---:|
| dock | 76 |
| canvas_pane | 60 |
| inspector_pane | 53 |
| menu | 51 |
| edit_buffer | 22 |
| file | 20 |
| lib | 18 |
| group_dialog | 14 |
| map | 9 |
| app_shell | 7 |
| title | 6 |

**What is wrong**

- **It is one struct with 38 fields**, and every one of those methods can read and write all of them.
- **Splitting files is not separating concerns.** Canvas interaction, inspector forms, menus, docking, file I/O, the group dialog and the minimap share one `&mut self`. Nothing stops `menu.rs` from mutating canvas drag state, and the call graph shows that these files call each other freely through `self`.
- **Wave 4 made it larger.** G1–G3 split `surface`, `menu_run` and the canvas and inspector bodies into **69 additional methods on the same struct**. Each function now passes the CC threshold, which is why the smell counts fell. But the type's total complexity rose (WMC 1099 → 1134), and so did the number of entry points into shared mutable state.
- **CodeRadar's god-class rule reports 0**, because no single file's slice of `impl WeaveWindow` is over the threshold. The aggregate is roughly 25× the god-class WMC bound.

**What a real decomposition looks like.** GPUI supports this directly:

- Extract `Inspector`, `MenuBar`, `Dock`, `GroupDialog` and `Minimap` as their own `Entity<…>`/`View` types, each owning its own fields.
- Have them talk to the window through events or a narrow handle, not `&mut WeaveWindow`.
- Start with the inspector (53 methods, a clear boundary: selected node in, edit commands out) and the group dialog (14 methods, modal, self-contained).
- The project memory says lace-widgets counterparts should be used for every control. Component extraction is also where that mapping is cheapest to apply.

### 6.3 Other large types

- **`Engine`: 159 → 169 methods over 5 files.** It is the same pattern on a smaller scale. Waves 1 and 3 added helpers to `Engine` instead of to `Scheduler`, `Graph` or `StaleBatch`. `StaleBatch` itself is a good example of the right move.
- **`CanvasView<C>`: 86 methods, WMC 308, in one file.** Pointer handling (`pointer_down` CC 21), layout and hit-testing all live together.
- **Silk `OnnxSidecarManager`: 50 methods over the 4 new onnx files.** The file split (`types / discovery / client / supervisor`) is real, but all four files still add methods to the one manager, so `supervisor.rs` and `client.rs` reach into the same state. The same applies to **`AgentLoop`** (43 methods over `config / events / model_call`).

### 6.4 Hub functions (fan-out ≥ 12, CC ≥ 8)

| Function | Fan-out | CC |
|---|---:|---:|
| `weave-silk/src/control.rs::call_with` | 18 | 20 |
| `weave-numpy/src/math.rs::Reduction.compute` | 15 | 20 |
| `weave-dev/src/compile/codegen.rs::emit_project` | 14 | 10 |
| `weave-dev/src/compile/classify.rs::analyze` | 14 | 9 |
| `weave-core/src/document.rs::Document.apply` | 13 | 15 |
| `weave-dev/src/lang.rs::check` | 12 | 26 |
| `weave-view/src/subway.rs::compute_subway_routes_with_stats_internal` | 12 | 18 |
| `weave-silk/src/compiled.rs::drive_graph` | 12 | 17 |
| Silk `AgentKernel.run_detached` / `run_sync` | 14 | — |

- **`call_with` is the worst.** It is a single dispatch that knows every control method and how to reach each one. A table of handlers, like the `_OPS` table Wave 5 introduced in Python, would flatten it.
- **`run_detached` and `run_sync` duplicate the same fan-out.** They differ only in how the result is delivered.

### 6.5 File-level call cycles

| Cycle | Edges |
|---|---|
| `weave-silk/src/kinds.rs` ↔ `runtime.rs` | 2 → / 2 ← |
| `sdk/python/…/spec/definition.py` ↔ `structure.py` | 1 → / 3 ← |

- No cycles in Silk.
- Both Weave cycles are small. In each, one file defines types and the other walks them, and both call back into the other. Moving the shared walker into one file, or into a third file, breaks the cycle.

---

## 7. CI

| Repo | State | Cause |
|---|---|---|
| **Weave** | every job blocked | GitHub billing (`48430912196`). The v0.2.3 release run `48409469834`: 3 jobs blocked by billing, macOS "not acquired". |
| **Silk** | red at clippy | `yeslogic-fontconfig-sys` cannot find `fontconfig.pc` (`48424367713`, `48424367729`). |

- **Silk.** `coverage.yml:57-64` already explains this failure and installs `libfontconfig1-dev libfreetype6-dev`. `rust.yml` needs the same apt step.
- **No Unix tests run in either repo.** R1's Unix data-loss path is exactly the kind of case only a Linux runner would catch.

---

## 8. Tests run

All runs were local, on Windows, from the scratch snapshots.

| Target | Result |
|---|---|
| `weave-core`, `weave-view`, `weave-stdlib`, `weave-silk`, `weave-dev`, `weave-plugin`, `weave-provider` lib | all pass |
| `weave-host` `bin` (incl. the new Q1 test) | 3 pass |
| `weave-provider` `net`, `wasm` | pass |
| `weave-provider` `component_tool`, `conform`, `function`, `native` | **fail: environment (see below)** |
| Python SDK (`sdk/python`) | 22 pass |
| `silk-okf` (incl. the R1 probe) and `silk-tools` | 75 + all integration pass |
| stdio probe on 0.2.4 | 3/3, 40/40, 400/400 replies, exit 0 |
| 0.2.3 Q2 test against 0.2.2 | **passes**, so it cannot detect Q2 (R2) |

**The four `weave-provider` failures**

- **The symptom.** All 20 errors are the nested guest `cargo build` dying with `LNK1181: cannot open input file '.obj'` while linking the `weave-node-macros` proc-macro.
- **The trigger.** The harness's `guest_target()` (`tests/common/mod.rs:27-34`) uses `canonicalize()`, which on Windows yields a `\\?\` verbatim path, and passes it as `CARGO_TARGET_DIR`. The link line in the log carries `\\?\…` paths.
- **They fail even when run alone.** I re-ran the four suites one at a time with `--test-threads=1`, and they still fail.
- **The same build outside the harness succeeds.** A plain `cargo build -p weave-node-macros` into the same `p4-guests` folder works.
- **It predates these commits.** The helper dates from P4 (`46e2080`) and is untouched by any commit reviewed here.
- **Not proven.** I could not reproduce it by setting a `\\?\` path by hand from Git Bash, so the `\\?\` path is the likely cause but not a confirmed one.
- **Fix to try.** Use `dunce::canonicalize`, or skip canonicalizing.

**Not run:** the GPUI app tests, and `silk-core`, `silk-models`, `silk-mcp`, `silk-nodes`, `silk-sandbox`.

- The first full Silk test run failed to link `wasmtime-internal-versioned-export-macros` (`LNK1104`) in the shared scratch target folder.
- The re-run used a fresh target folder and covered only the crates the fixes touched.

---

## 9. Suggested order

1. **R1.** Rotate only as the owner (or under the lock), and fix the doc. This is the one finding that loses diagnostics, and on Unix logs, in normal use: a second Silk attaching to a busy database.
2. **CI.** Add the fontconfig apt step to Silk's `rust.yml`. Resolve Weave's billing, or add a self-hosted/Windows-local gate, before the next tag (R4).
3. **R2 / R3.** Make the Q2 test stall past a real timeout. Make `end()`'s doc match the code, or implement `abort_write`.
4. **R5.** Reinstate a long backstop `SO_SNDTIMEO`.
5. **`WeaveWindow`.** Stop adding methods to it. Extract the inspector and group dialog as GPUI entities first, then menus and dock (§6.2). Apply the same idea to `Engine` and `OnnxSidecarManager` before they reach the same size.
6. **Leftover clones.** The plan's C3 and C5, plus the Silk 4-way settings-row clone.
7. **The rest.** R6–R13 and the provider-test path fix.
