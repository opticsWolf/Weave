# 12 — Review of the fixes for review 11

**Scope.** This reviews the commits that answer [11-IMPLEMENTATION-REVIEW.md](11-IMPLEMENTATION-REVIEW.md):

- **Weave** `5a60f4f..40112b0` on local `dev_rustify` (6 commits ahead of `origin`, not pushed):
  - `6bb3fcf`: control / TCP (A1, A3–A7, H2)
  - `0397415`: live mailboxes (C1–C4)
  - `68d7e8c`: Python probe, wasm traps, dock (D1–D3, F1, G1)
  - `40112b0`: test fix
- **Silk** `e36d423..804651f` on local `dev_rustify` (1 commit ahead, not pushed, not tagged): A2, B1–B4, E1–E3 and F1.

**Method**

- Read both full diffs and the code around every change.
- Read the `process-wrap 10.0.2` and `cap-primitives 4.0.3` sources the fixes rely on.
- Built Weave `40112b0` in a scratch copy and ran two probe tests against it. The probes were never added to either repository.

Every `file:line` refers to the two commits above.

**Severity** is the same scale as in 11: **High** / **Medium** / **Low** / **Plan**.

---

## 1. Status of the findings from 11

| # | Was | Status | Note |
|---|---|---|---|
| A1 | High | **Fixed** | The whole `plugins.*` namespace is gated, MCP `plugins_*` too; tested |
| A2 | High | **Fixed**, see N14 | The token is sent. Correction: Silk has no production TCP caller (see §3) |
| A3 | Medium | **Fixed** | `Conn::closing` drops every later line; tested |
| A4 | Medium | **Fixed, with new issues** | Queues bounded, but see N3 and N4 |
| A5 | Low | **Fixed** | The terminator is trimmed before the cap check. Still closes with no error reply (N16) |
| A6 | Low | **Partly** | Same-pid stale file removed, `create_new` + `0600`. Other pids' stale files and the Windows `temp_dir` fallback remain (N15) |
| A7 | Low | **Fixed** | One handshake attempt per connection; tested |
| B1 | High | **Fixed**, see N18 | `open_dir_nofollow`, plus a reparse check on Windows. The exact symlink case has not run anywhere |
| B2 | Medium | **Fixed, new risk** | macOS `F_GETPATH` added; other Unix refuse. The path comparison does not fold case or normalisation (N5) |
| B3 | Medium | **Fixed** | `append` goes through `open_append` |
| B4 | Low | **Fixed** | `AlreadyExists` and a no-follow open; no path check |
| C1 | Medium | **Fixed** | Soft cap: an empty port always admits one chunk |
| C2 | Medium | **Partly** | The marker is gone, but the out-of-band report reaches no editor or subscriber (N2) |
| C3 | Medium | **Fixed, new High** | One ordered queue; it is no longer bounded (N1) |
| C4 | Low | **Fixed** (documented) | |
| D1 | Medium | **Fixed** | Probes run outside the lock under a 10 s timeout. Duplicate probes (N9) |
| D2 | Medium | **Fixed** | Evict and re-probe. The trigger is too broad (N8) |
| D3 | Low | **No-op**; 11 was wrong | `set_cwd` has no caller (N10) |
| E1 | Medium | **Fixed** | `NotFound` / `PermissionDenied` / `InvalidInput` are no longer guard failures. Trade-off in N11 |
| E2 | Medium | **Fixed** | Breakaway on Windows, `process_group(0)` on Unix. Residual: the stderr pipe (N13) |
| E3 | Medium | **Fixed** | Toolchain probe and Weave transport go through `spawn_std` with `FailClosed`. Side effects in N12 |
| E4 | Low | **Resolved upstream** | `process-wrap 10.0.2` `JobObject::wrap_child` calls `terminate_child` on every failure path (`std/job_object.rs` ≈90–113). Nothing leaks |
| F1 | Low | **Fixed in both repos** | Rust panics still read as a memory stop; the two repos diverge (N17) |
| G1 | Plan | **Partly** | Retain and layout moved to handlers. `render` still mutates the dock (N7); new retry loop (N6) |
| H1 | Plan | **Repeated** | Nothing pushed or tagged. Weave still builds Silk `v0.5.0` (N19) |
| H2 | Plan | **Fixed** | Docs and `errors.json` name `weave.handshake` |

---

## 2. New findings

| # | Sev | Repo | Finding |
|---|---|---|---|
| N1 | High | Weave | The live mailbox is unbounded again: interleaved display and progress frames are never coalesced (**verified**) |
| N2 | Medium | Weave | Stream truncation is reported out of band, but nothing delivers it to the editor or to event subscribers |
| N3 | Medium | Weave | A pipe (stdio) connection that is "given up" becomes a zombie: its requests are silently dropped forever |
| N4 | Medium | Weave | Event notes count toward the give-up, so a subscriber that stalls for a few seconds is disconnected |
| N5 | Medium | Silk | macOS verification compares paths without case or Unicode folding, so it can refuse legitimate writes. It has never been run on macOS |
| N6 | Medium | Weave | The `apply_dock_layout` retry chain is unbounded: it spins while there is no window |
| N7 | Low | Weave | `render` still unpins, removes and adds dock panels (`place_panels`); G1 is only half done |
| N8 | Low | Weave | Any `ModuleNotFoundError` at worker start triggers the D2 re-probe, not just a missing worker module |
| N9 | Low | Weave | Unlocked probes are not de-duplicated: N concurrent first spawns start up to 2N interpreters |
| N10 | Low | Weave | `ProcessBackend::set_cwd` has no caller, so the D3 fix is dead code |
| N11 | Low | Silk | E1 classifies a job-assignment `ACCESS_DENIED` as "program refused", which changes `LogAndContinue` |
| N12 | Low | Silk | The toolchain probe now runs with a scrubbed environment and waits for the whole job |
| N13 | Low | Silk | The detached `okf serve` still writes its stderr into a pipe that Silk owns |
| N14 | Low | Silk × Weave | Token variable names differ between the repos, and the A2 test still uses a fake listener |
| N15 | Low | Weave | Token files left by other crashed pids accumulate; the Windows `temp_dir` fallback still has no ACL |
| N16 | Low | Weave | The TCP gate is sound only because framing rejects `[` lines; over-long or batch lines close with no error |
| N17 | Low | Both | F1 residue: Rust panics trap as `unreachable`; Weave and Silk classify fuel differently |
| N18 | Low | Silk | Test gaps: the B1 symlink case has only run as a junction; `set_var` in a parallel test binary |
| N19 | Plan | Both | Fixes are unpushed and untagged, and Weave's lock still points at Silk `e36d423` |

---

### N1 — The live mailbox is unbounded again (High, verified)

`weave-control/src/live_channel.rs:325` `merge` now coalesces a display or progress frame only with the **last** item in the queue (`state.queue.back_mut()`). A run that interleaves two kinds therefore appends one item per frame, for as long as nobody drains. The interleaved kinds can be:

- `display` and `progress`, the normal "loss = x; progress i" loop;
- two display names;
- display and stream once the stream port is capped.

Only stream **bytes** are capped (`push_chunk`, `:370`). Display and progress items have no bound. Display values can be large: images, plots and tables.

**Probe** (scratch build of `40112b0`): 50,000 × (`display "loss"`, `progress`) with no drain, then `take()`:

```
updates retained for 100000 frames sent: 100000
```

The pre-fix design kept 2 items here. This is exactly the memory growth W6.1 bounded: a minimised window or a paused UI, plus a training-loop node. The module doc still promises the old behaviour: "what is *retained* is bounded by the rules below" (`:24`).

**Fix direction:** keep the order, but bound replace-semantics items by key.

- On a display or progress frame, remove the older queued item with the same `(node, run_gen, name)` or `(node, run_gen)` and push the new one at the back. Use an index map from key to queue slot, or a generation counter per key that is skipped at drain time.
- The newest value then sits at its latest position, so "done after the chunks" still holds. Retention is bounded by the number of distinct keys plus the stream cap.
- Add the probe above as a regression test.

### N2 — Truncation reaches no user (Medium)

C2's out-of-band report exists in three places:

- `Batch::truncations`;
- `LiveUpdate::truncations` (`flight.rs:351`);
- `report()`'s `"truncated"` field (`flight.rs:515–536`).

But:

- **The event omits it.** `Control::log_live_updates` (`weave-control/src/lib.rs:773–789`) builds the `node.live` event from `displays`, `progress` and `streams` only. That event is what the editor (`weave-view/src/graph.rs:402`ff) and every `events.subscribe` client see.
- **The common path drops it.** `Control::tick` (`lib.rs:796`) is the path `serve()` and GUI polling use for almost every frame, and it discards truncations entirely.
- **Nobody reads the reply field.** Only the `graph.start` reply carries `"truncated"`, and no client reads that field. A grep of `apps/`, `weave-view`, `weave-gpui-ext`, `weave-host` and `weave-dev` finds no reader.
- **The only visible report is in compiled apps.** The compiled driver prints to stderr (`weave-silk/src/compiled.rs:897`).

So the editor now shows a **silently shorter** stream. The old in-band marker was wrong-typed, but at least it was visible. The fix removed the type error and, with it, the visibility C2 asked for.

**Fix direction:**

- Add `"truncated": [{port, dropped}]` to the `node.live` event, from the same `LiveUpdate`.
- Have `weave-view` keep a per-port dropped count that the panel shows.

### N3 — A given-up pipe connection becomes a zombie (Medium)

`Conn::give_up` (`server.rs:229`) sets `closing = true` and shuts down the socket, **if there is one**. A `Transport::Local` connection (`attach` / `attach_stdio`: stdio, MCP over stdio, `weave-dev serve` under Silk) has `socket: None`. Then:

- no `Outgoing::Close` is queued (`send_line` gave up instead);
- nothing is shut down;
- the connection stays in `conns` until the client closes stdin;
- `message()` silently drops every later request (`:478`).

The client keeps its pipe open and blocks forever on a reply that never comes. Silk's `Transport::call` has no timeout (`silk-tools/src/weave.rs` `call` loops on `read_line`).

The trigger is the same as A4's: the writer is blocked on a full pipe while 256 lines queue up behind it. A local pipe peer is trusted by design (it may call every method), so the "slow reader is hostile" rationale does not apply to it.

**Fix direction:**

- For `Transport::Local`, never give up. Fall back to the A4 note-dropping in N4, and let replies wait.
- Or, if a pipe must be given up, end it visibly: drop `out` so the writer ends, log the reason, and remove the `Conn`.

### N4 — Event notes cause disconnects (Medium)

`notify` (`server.rs:595`, `:608`) pushes each `weave.events` note through `send_line`. On a full queue, that gives up the connection. A subscriber therefore needs to stall only long enough to fill:

- the socket buffer; then
- 256 notes. `serve()` ticks every 25 ms while evaluating, so that is about 6 s.

After that it is disconnected. `weave-gpui --connect` subscribes (`apps/weave-gpui/src/main.rs:264`), so a GUI that freezes briefly during a remote evaluation (a large redraw, a debugger, laptop sleep) loses its server connection. Before A4, it buffered.

Notes are **resumable by sequence number**: `notify` sends `events_since(since)` and then advances `subscribed`. A note that does not fit can simply be skipped without advancing `subscribed`, and the next tick resends everything since. That is the "drop notes, resync" option 11 suggested, and it costs nothing.

**Fix direction:** in `notify`, `try_send` the note. On `Full`, leave `c.subscribed` unchanged and do **not** give up. Reserve the give-up for replies.

### N5 — macOS verification can refuse legitimate writes (Medium)

`handle.rs` (`mod imp` for macOS, ≈`:120–140`) now returns `fcntl(F_GETPATH)`. `verify` / `asked_where` compare that path with `path::same` → `grants::key` (`grants.rs:85`). That comparison folds case **only on Windows**.

- **Case:** the default APFS volume is case-insensitive, so `F_GETPATH` reports the name as stored on disk. A write to `Notes.md` when `notes.md` exists opens the same file, reports `.../notes.md`, does not match the asked-for path, and is **refused** as "not the entry the sandbox checked".
- **Unicode normalisation:** APFS is normalisation-insensitive but preserves the stored form. A file created in NFD (Finder, older HFS+ copies, names such as `Müller`) does not match an NFC request.
- **Never run:** the commit says the macOS path was only *type-checked* (`cargo check --target aarch64-apple-darwin`). Before this change, macOS ran no check at all. It now runs one that has never executed.

**Fix direction:**

- On Unix, verify **identity**, not spelling: compare `(st_dev, st_ino)` of the opened handle with a no-follow `fstatat` of the name in the verified parent handle.
- Failing that, fold case and normalisation on macOS.
- Run the `write_leaf` suite on a macOS runner before tagging.

### N6 — `apply_dock_layout` retry chain is unbounded (Medium)

`dock.rs:986–1008`: when `with_window` fails, the layout is parked in `pending_layout`. `retry = self.pending_layout.is_none()` (`:999`) is true, so a task is spawned that calls `apply_pending_layout` (`:1026`).

`apply_pending_layout` **`take()`s `pending_layout` first** and then calls `apply_dock_layout` again. If the window is still unavailable, `pending_layout` is `None` at that point, so `retry` is true again and the task spawns its successor. Each task spawns exactly one more, with no back-off. The code comment claims the opposite ("so a window that has gone cannot queue them forever").

`with_window` fails when:

- `self.window` is `None`, which is before `first_frame`: any `apply_layout`, `new_session` or `open_path` that runs before the first frame;
- `update_window` errors because the window was closed while the entity is still alive.

In both cases the foreground executor runs a hot task loop. In tests, `run_until_parked` never parks.

**Fix direction:** if `self.window.is_none()`, park the layout for `first_frame` without spawning. Otherwise allow one retry: pass an `attempt` flag, or do not `take()` inside the retry task.

### N7 — `render` still mutates the dock (Low / Plan)

`render` now calls `place_dock` (`lib.rs:916`), and from there `place_panels` (`dock.rs:520`). That still does all of the following:

- `unpin` and `remove_panel` for hidden panels;
- removes keys from `docks.panel_views` (`:539`);
- `retire_empty_docks` (`remove_dock`);
- `add_panel_view(…, DockPlacement::Right, …)` (`:576`);
- creates panel entities (`panel_view`);
- updates titles.

It is idempotent over settled state, which is what the new test checks (`apps/weave-gpui/tests/shell.rs`, `a_frame_with_no_event_changes_no_panel_or_dock_state`). But the actual dock mutation behind every hide, close and show still happens in the next frame, not in the handler.

Because `apply_layout` now usually defers to a task (N6), one frame can also run between the panel-state change and the arrangement. Newly shown panels then flash into the right dock before the layout moves them.

V2 W4.2 asked for the mutation to leave `render`. The decision left, but the execution did not. Either finish the move (call `place_panels` from the handlers that change `Panels`), or record in the plan that W4.2 is satisfied by "idempotent in render".

### N8 — D2 re-probe trigger is too broad (Low)

`says_missing_module` (`weave-provider/src/process.rs:293`) matches any `ModuleNotFoundError` or `No module named` on stderr. A node file that imports a package the user has not installed (`numpy`) also matches, if the import happens before the hello. Each such start then costs:

- a forgotten cache entry;
- up to 2 × `PROBE_TIMEOUT` of probing;
- a second spawn.

This happens on **every** attempt, because the "once" is per spawn, not per key.

**Fix direction:** match only the worker modules (`No module named 'weave_node'`, `'weave.sdk'`, `'weave'`). Remember that a key was re-probed and skip it until a successful start.

### N9 — Duplicate probes (Low)

D1 moved the probe out of the lock (`worker_module`, `:271`), but nothing marks a probe as already running. A graph whose Python nodes start together launches one probe per spawn, each up to two interpreters, until the first answer is cached.

On a cold Windows start with antivirus scanning, that burst can push probes past `PROBE_TIMEOUT`. A timed-out probe falls back to `WORKER_MODULE`, and that answer is cached. For 0.2 installs, D2 then has to repair it at the next start failure.

**Fix direction:** add an in-flight entry per key (a `OnceLock`, or a `Condvar` keyed by `ProbeKey`), so one probe answers every waiter.

### N10 — D3 is dead code, and 11's D3 was a false positive (Low)

`ProcessBackend::set_cwd` (`process.rs:539`) has no caller anywhere in the workspace. `cwd` is always `None`, so both the worker and the probe run in Weave's own working directory, as they did before. 11's D3 assumed a configured worker cwd that does not exist. The new `ProbeKey.cwd` and its test are harmless but unused.

Either wire `set_cwd`, for example from the plugin root, or drop it.

### N11 — E1's classification changes `LogAndContinue` (Low)

`refused_the_program` (`silk-sandbox/src/process.rs:362`) treats `PermissionDenied` as the program's own refusal. On Windows, `process-wrap`'s `make_job_object` (`AssignProcessToJobObject`) fails with `ERROR_ACCESS_DENIED`, which is `PermissionDenied`, when a parent job forbids nesting or breakaway. On Unix, `setpgid` `EPERM` is the same kind.

A `LogAndContinue` sidecar (`llama-server`, `onnx`) then **fails to start** instead of running unguarded, which contradicts `SpawnPolicy::LogAndContinue`'s doc. The commit acknowledges this trade-off, but the policy's doc comment does not.

**Fix direction:** either document it on the policy, or check for `NotFound` / `PermissionDenied` *before* spawning (the file exists and is executable) and let a post-spawn `PermissionDenied` stay a guard failure.

### N12 — Toolchain probe behaviour changed in two ways (Low)

`silk-nodes/src/kinds/toolchain.rs:218` `run` now changes two things:

- **Scrubbed environment.** `scrubbed_env` (allow-list at `silk-sandbox/src/process.rs:55–93`) drops `LD_LIBRARY_PATH`, `DYLD_*`, `JAVA_HOME`, `CONDA_*`, `PYTHONHOME`, `PYENV_*`, `NODE_PATH` and similar. Interpreters and shims that need them (custom-built Pythons, conda without activation, pyenv or asdf shims) now fail the probe and appear as "broken" in the node's status. If the later tool *execution* also runs scrubbed, this is consistent. If it does not, the probe now disagrees with reality.
- **Waits for the whole job.** `process-wrap`'s `JobObjectChild::try_wait` (`std/job_object.rs` ≈182) returns `None` until the **whole job** is empty. A tool whose `--version` leaves a background server behind is therefore reported as "did not answer within 10s", and its server is killed.

Neither change is mentioned in the commit message or the node doc.

### N13 — "Detached" `okf serve` still holds a pipe to Silk (Low)

`silk-okf/src/daemon.rs:286` gives the detached daemon `stderr(Stdio::piped())`, and Silk reads a tail of it for start-up errors. Once Silk exits, every later write the daemon makes to stderr hits a broken pipe:

- Rust and Python ignore `SIGPIPE`, so the writes fail with `EPIPE` instead of killing the daemon;
- a Rust `eprintln!` panics on that error;
- Python `logging` swallows it.

E2's intent ("outlives Silk") holds only if `okf serve` tolerates that. Hand the daemon a log file (it already takes `--log`) or `Stdio::null()` once the start-up handshake has been read.

### N14 — A2 interop is not pinned down (Low)

- **Weave** reads `WEAVE_CONTROL_TOKEN` and takes `--token-file` (server) or `--connect-token-file` (GUI).
- **Silk** reads `WEAVE_CONTROL_TOKEN`, plus `WEAVE_TOKEN` and `WEAVE_CONTROL_TOKEN_FILE`, which Weave does not know (`silk-tools/src/weave.rs:213`). `WEAVE_TOKEN` is generic enough to pick up an unrelated credential and send it to whatever address is configured.
- **The test is still a fake.** `silk-tools/tests/weave_tcp.rs` re-implements Weave's handshake check, so there is still no test against Weave's real listener. The same gap let A2 through.

**Correction to 11:** `Transport::tcp` has **no production caller** in Silk. The only production transport is `Transport::spawn` (stdio, `weave.rs:321`). A2 was an API break, not a broken workflow, so it was not "High" as 11 rated it.

The broader A1 gate also means `node_dev` / `suites` (`plugins.list`, `plugins.load`, `plugins.reload`) would need `--allow-tcp-plugins` if they were ever pointed at TCP.

### N15 — A6 is only partly done (Low)

`write_token` (`server.rs:933`) removes a stale file only for **this** pid (`:937`). Files `control-<pid>.token` left by other crashed runs are never swept, so they accumulate, and a tool that discovers servers by globbing `token_dir()` still finds dead ones. `token_dir()` (`:963`) still falls back to `temp_dir()` with no ACL on Windows.

**Fix direction:** at start-up, sweep `control-*.token` files whose pid is not alive. On Windows, refuse the `temp_dir` fallback or apply an owner-only DACL.

### N16 — The TCP gate depends on framing (Low)

`forbidden` (`server.rs:525`) inspects only a top-level `"method"`. `Control::handle_value` (`lib.rs:899`) accepts JSON-RPC **batches**, and a batch has no top-level `method`.

The gate is sound today only because TCP `frame()` (`server.rs:721`) rejects any line that does not start with `{`. A probe sending `[{"method":"plugins.list"}, {"method":"plugins.pin"}]` over TCP got the connection closed, not a dispatch. Nothing documents or tests that dependency, so a later "allow batches over TCP" change would silently reopen A1.

**Fix direction:**

- Make `forbidden` check every element of an array.
- Add a test that sends a batch over TCP.
- Both an over-long line (A5) and a batch line close the socket with **no error reply**. Send a `-32700` or `-32600` reply before closing, so clients can tell a refusal from a drop.

### N17 — F1 residue (Low)

- **Rust panics.** Rust guests compiled to `wasm32` turn a panic into an `unreachable` instruction. After a *recovered* growth refusal, any unrelated Rust panic is still reported as `MEMORY_BUDGET_EXCEEDED`, in both Weave (`wasm.rs:444`) and Silk (`silk-tools/src/wasm.rs:280`). Rust is the most common guest language, so F1 is only fixed for non-panic traps.
- **Fuel diverges.** Weave reports `OutOfFuel` as `FUEL_BUDGET_EXCEEDED` with or without a refusal. Silk has no fuel arm, so it says "the component trapped: … (memory growth was refused earlier in this call)". If Silk meters fuel, the two implementations of the same `weave:fn` contract disagree. Add the scenario to the shared `conformance.json`.

### N18 — Test gaps (Low)

- **B1 never ran as a symlink.** This machine cannot create symlinks unelevated (`mklink /D` refused), so `a_directory_link_inside_the_grant_is_refused_before_any_write` took the **junction** fallback (`write_leaf.rs:93`). The relative-symlink case, the one cap-std follows, has not executed on any platform: Linux and macOS were only type-checked. Run Silk CI on Linux and macOS before tagging.
- **Racy test.** `a_probe_does_not_inherit_a_secret` (`toolchain.rs:427`) calls `std::env::set_var` in a multi-threaded test binary whose other tests read the environment (`scrubbed_env` → `std::env::vars`). Concurrent `setenv` and `getenv` is undefined on glibc (Rust 2024 makes `set_var` `unsafe` for this reason). Pass the variable through a child-only environment instead.

### N19 — Release state (Plan)

H1 is repeating:

- Weave is 6 commits and Silk 1 commit ahead of `origin`. Silk has no new tag.
- Weave's `crates/weave-silk/Cargo.toml` pins `silk-*` at git tag `v0.5.0`, and `Cargo.lock` resolves `silk-sandbox` to `e36d423`. **The B1/B3 sandbox fixes are therefore not in any Weave build.**

As in 11, the security fix should ship on its own:

1. Push Silk and tag it `v0.5.1`.
2. Repin Weave to `v0.5.1`.
3. Run `cargo xtask pins --weave`.

Do this before treating B1 as closed.

---

## 3. Corrections to 11

- **A2** was overstated. Silk's production path to Weave is stdio (`Transport::spawn`); `Transport::tcp` is an API with no caller. The break was real but did not stop any workflow.
- **D3** was a false positive. Workers never had a configured cwd (see N10).
- **E4** is moot on `process-wrap 10.0.2`. `JobObject::wrap_child` terminates the child on every failure path.

---

## 4. Suggested order

1. **N1:** restore the mailbox bound before more panels depend on ordered drains. Add the 100k interleave probe as a test.
2. **N19:** push Silk, tag `v0.5.1`, and repin Weave, so B1 and B3 actually reach Weave.
3. **N3, N4:** never give up a local pipe; skip event notes instead of giving up a subscriber.
4. **N2:** put truncations into `node.live` and show them in the panel.
5. **N5, N18:** run the sandbox suite on macOS and Linux, and switch Unix verification to an `(st_dev, st_ino)` identity check.
6. **N6:** bound the layout retry.
7. The rest are low-severity items and documentation (N7–N17).
